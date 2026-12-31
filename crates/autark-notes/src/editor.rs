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

/// The space between lines. All of it goes over a line, and none under one: GTK looks a point under a line's text up
/// by the line's whole length, hidden characters counted, as if it were the length shown, and aborts when that runs
/// past the lines that follow (`gtk_text_layout_get_iter_at_position`). Every pointer move, click and drag asks it.
/// With the text's own height it makes the drawn 28 from line to line.
const GAP: i32 = 9;
/// The same between the display lines of one wrapped line.
const WRAPPED: i32 = 5;
/// From a task's box to its words: the box and the space after it.
const TASK_WORDS: i32 = 26;
/// A column of a drawn table is at least this wide: the first, and each of the others.
const COLUMNS: (i32, i32) = (64, 120);
/// Room at the ends of a line for the pill of a link there.
const EDGE: i32 = 2;
/// The most frames a scroll to the cursor follows it while the note is laid out: four seconds at 60 Hz.
const REVEAL_FRAMES: i32 = 240;
/// From a quote's bar to its words.
const QUOTE_INDENT: i32 = 15;
/// How small the source under a check box is set.
const DRAWN_SCALE: f64 = 0.6;

/// Something at a place in the view: its name, and where it is, in the view's own coordinates.
pub type Placed = Option<(String, gdk::Rectangle)>;

mod body {
    use std::cell::RefCell;

    use gtk::glib;
    use gtk::subclass::prelude::*;

    /// Draws what lies under the text, in the text's own coordinates.
    type Under = Box<dyn Fn(&gtk::Snapshot)>;

    mod imp {
        use super::*;

        #[derive(Default)]
        pub struct Body {
            pub under: RefCell<Option<Under>>,
        }

        #[glib::object_subclass]
        impl ObjectSubclass for Body {
            const NAME: &'static str = "AutarkNotesBody";
            type Type = super::Body;
            type ParentType = gtk::TextView;
        }

        impl ObjectImpl for Body {}
        impl WidgetImpl for Body {}

        impl TextViewImpl for Body {
            fn snapshot_layer(&self, layer: gtk::TextViewLayer, snapshot: gtk::Snapshot) {
                if layer == gtk::TextViewLayer::BelowText
                    && let Some(under) = &*self.under.borrow()
                {
                    under(&snapshot);
                }
            }
        }
    }

    glib::wrapper! {
        /// A text view with the rounded pills of links and tags, and the bar of a quote, under its text.
        pub struct Body(ObjectSubclass<imp::Body>)
            @extends gtk::TextView, gtk::Widget,
            @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Scrollable;
    }

    impl Body {
        pub fn set_under(&self, under: impl Fn(&gtk::Snapshot) + 'static) {
            *self.imp().under.borrow_mut() = Some(Box::new(under));
        }
    }
}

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
    /// Whether a scroll to the cursor is waiting for its frame.
    revealing: Cell<bool>,
    /// The tags the text was last given, and the edits since, so a key restyles only what it changed.
    painted: RefCell<Vec<Mark>>,
    edit: Cell<Option<Edit>>,
    edits: Cell<usize>,
    on_edit: Callback<()>,
    on_link: Callback<(String, bool)>,
    on_rename: Callback<String>,
    on_bracket: Callback<Placed>,
    /// Where the open `[[` last reported begins, and what was typed after it.
    bracket: RefCell<Option<(usize, String)>>,
    on_point: Callback<Placed>,
    /// Where the link the pointer is on begins.
    pointed: Cell<Option<usize>>,
}

impl Editor {
    pub fn new() -> Rc<Self> {
        let title = gtk::Entry::builder().placeholder_text("Title").build();
        title.add_css_class("title");
        let buffer = gtk::TextBuffer::new(None);
        let body: body::Body = glib::Object::new();
        let view: gtk::TextView = body.clone().upcast();
        view.set_buffer(Some(&buffer));
        view.set_wrap_mode(gtk::WrapMode::WordChar);
        view.set_pixels_above_lines(GAP);
        view.set_pixels_inside_wrap(WRAPPED);
        view.set_left_margin(EDGE);
        view.set_right_margin(EDGE);
        view.set_vexpand(true);
        view.add_css_class("body");
        create_tags(&view);

        // The first line has its gap over it, which is what stands between it and the title.
        let article = gtk::Box::new(gtk::Orientation::Vertical, 0);
        article.add_css_class("article");
        let overlay = gtk::Overlay::builder().vexpand(true).child(&view).build();
        article.append(&title);
        article.append(&overlay);
        let widget = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&article)
            .build();
        // The viewport would bring the whole text into sight as it takes the keyboard, which for a note longer than
        // the window is its end: a click near the top of one would jump there. The note scrolls to the cursor instead
        // (`reveal_cursor`).
        if let Some(viewport) = widget.child().and_downcast::<gtk::Viewport>() {
            viewport.set_scroll_to_focus(false);
        }

        let editor = Rc::new(Self {
            revealing: Cell::new(false),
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
            on_bracket: RefCell::default(),
            bracket: RefCell::default(),
            on_point: RefCell::default(),
            pointed: Cell::new(None),
        });
        *editor.this.borrow_mut() = Rc::downgrade(&editor);
        let weak = Rc::downgrade(&editor);
        body.set_under(move |snapshot| {
            if let Some(editor) = weak.upgrade() {
                editor.draw_under(snapshot);
            }
        });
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
            // What was pointed at may have moved from under the pointer.
            editor.report_point(None);
            if let Some(on_edit) = &*editor.on_edit.borrow() {
                on_edit(());
            }
            editor.check_bracket();
        });

        let weak = Rc::downgrade(self);
        self.buffer.connect_cursor_position_notify(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.follow_cursor();
                editor.check_bracket();
                if !editor.loading.get() && editor.view.has_focus() {
                    editor.reveal_cursor();
                }
            }
        });

        let focus = gtk::EventControllerFocus::new();
        let scrolled = self.widget.vadjustment();
        focus.connect_enter(move |_| scrolled.set_value(scrolled.lower()));
        self.title.add_controller(focus);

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
                editor.report_bracket(None);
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
            if let Some(editor) = weak.upgrade() {
                editor.point(x, y);
            }
        });
        let weak = Rc::downgrade(self);
        motion.connect_leave(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.report_point(None);
            }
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
        self.report_bracket(None);
        self.report_point(None);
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
        self.report_point(None);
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
        let mut marks: Vec<Mark> = spans
            .iter()
            .map(|span| (span.start, span.end, tag_name(&span.style)))
            .chain(
                markdown::spacing(&text, self.editing.get())
                    .into_iter()
                    .map(|(start, end, space)| (start, end, space_tag(space))),
            )
            .collect();
        // In the text's order, so that what is the same before and after an edit lines up (`restyle_range`).
        marks.sort_by_key(|mark| mark.0);
        marks.extend(matches.iter().map(|&(start, end)| (start, end, "match")));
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
        self.paint_pointed();
        if everything {
            // The pills of a note just loaded are drawn by where its lines were taken to be, before GTK had worked
            // out their heights, and nothing else draws them again: once more, when it has.
            let view = self.view.clone();
            glib::idle_add_local_once(move || view.queue_draw());
        }
    }

    /// Marks every place `query` appears, ignoring case, and returns how many there are.
    pub fn find(&self, query: &str) -> usize {
        self.query.replace(query.to_owned());
        // While it looks, the selection is the match it is on, and is drawn filled (editor.css).
        if query.is_empty() {
            self.view.remove_css_class("finding");
        } else {
            self.view.add_css_class("finding");
        }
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
        // As on the cursor's line: what is drawn over its source (a table, a check box) gives way, to show the match.
        let line = Some(from.line() as usize);
        if self.editing.replace(line) != line {
            self.highlight();
        }
        self.reveal_cursor();
    }

    /// Scrolls the note until the cursor is in sight. The text is not what scrolls (the title goes with it), so GTK's
    /// own ways of doing this move nothing. It is done once what was typed or revealed has been laid out, from the
    /// second frame on. In a very long note just opened the lines above are measured over many frames, moving the
    /// cursor down as they are: it is followed until it is where it was the frame before and the page is as tall as it
    /// is low, or for [`REVEAL_FRAMES`].
    fn reveal_cursor(&self) {
        if self.revealing.replace(true) {
            return;
        }
        let weak = self.this.borrow().clone();
        let frames = Cell::new(0);
        let last = Cell::new(None);
        self.view.add_tick_callback(move |view, _| {
            let frame = frames.replace(frames.get() + 1);
            if frame == 0 {
                return glib::ControlFlow::Continue;
            }
            let Some(editor) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let buffer = &editor.buffer;
            let cursor = buffer.iter_at_offset(buffer.cursor_position());
            let at = view.cursor_locations(Some(&cursor)).0;
            let (x, y) = view.buffer_to_window_coords(gtk::TextWindowType::Widget, at.x(), at.y());
            let point = gtk::graphene::Point::new(x as f32, y as f32);
            if let Some(point) = view.compute_point(&editor.widget, &point) {
                let scrolled = editor.widget.vadjustment();
                let top = scrolled.value() + f64::from(point.y());
                let bottom = top + f64::from(at.height());
                let still = last.replace(Some(top)) == Some(top);
                // A little of the lines around it too.
                scrolled.clamp_page(top - 8.0, bottom + 8.0);
                if (!still || bottom > scrolled.upper()) && frame < REVEAL_FRAMES {
                    return glib::ControlFlow::Continue;
                }
            }
            editor.revealing.set(false);
            glib::ControlFlow::Break
        });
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
        self.reveal_cursor();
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
        if !boxes.is_empty() {
            self.fit_task_marks();
        }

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
                    // By now the view has its font, which a note loaded before the window was up did not.
                    if !editor.layer.borrow().checks.is_empty() {
                        editor.fit_task_marks();
                    }
                    editor.overlay.queue_allocate();
                }
            });
        }
    }

    /// Spreads the unseen `- [ ] ` under a task's box so that its words start where they are drawn.
    fn fit_task_marks(&self) {
        let Some(tag) = self.buffer.tag_table().lookup("drawn") else {
            return;
        };
        let layout = self.view.create_pango_layout(Some("- [ ] "));
        // As the tags set it: all of it small, and the `[ ]` in the check box's face.
        let set = pango::AttrList::new();
        set.insert(pango::AttrFloat::new_scale(DRAWN_SCALE));
        let mut mono = pango::AttrString::new_family("Geist Mono, monospace");
        let mut bold = pango::AttrInt::new_weight(pango::Weight::Bold);
        for attr in [&mut mono as &mut pango::Attribute, &mut bold] {
            attr.set_start_index(2);
            attr.set_end_index(5);
        }
        set.insert(mono);
        set.insert(bold);
        layout.set_attributes(Some(&set));
        let short = TASK_WORDS * pango::SCALE - layout.size().0;
        // Six characters, each as much further on.
        let spacing = (short / 6).max(0);
        if tag.letter_spacing() != spacing {
            tag.set_letter_spacing(spacing);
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
        // A line's text starts under its gap.
        let (x, y) = window(left, top + self.view.pixels_above_lines());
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
        autark_common::launch::open_uri_later("notes", address, &context);
    }
}

/// A grid of labels for `table`, and a widget in each of its rows to size.
/// What is drawn under the text, and the two hooks for what pops up over it.
impl Editor {
    /// Calls `f` as a `[[` is typed into, with what has been typed of the name and where the cursor is; and with
    /// nothing once the cursor is out of it. Nothing in code.
    pub fn connect_bracket(&self, f: impl Fn(Placed) + 'static) {
        *self.on_bracket.borrow_mut() = Some(Box::new(f));
    }

    /// Calls `f` as the pointer comes to a link to a note, with the note's name and the link's place, and with
    /// nothing once it is off it.
    pub fn connect_point(&self, f: impl Fn(Placed) + 'static) {
        *self.on_point.borrow_mut() = Some(Box::new(f));
    }

    /// Puts `[[name]]` where a `[[` is being typed into, with the cursor after it, as one step to undo.
    pub fn complete(&self, name: &str) {
        let cursor = self.buffer.cursor_position() as usize;
        let Some((from, to, with)) = markdown::completion(&self.text(), cursor, name) else {
            return;
        };
        self.replace_range(from, to, &with);
        let after = from + with.chars().count();
        self.buffer
            .place_cursor(&self.buffer.iter_at_offset(after as i32));
    }

    /// A rectangle of the text's, in the view's own coordinates.
    fn in_view(&self, at: gdk::Rectangle) -> gdk::Rectangle {
        let (x, y) = self
            .view
            .buffer_to_window_coords(gtk::TextWindowType::Widget, at.x(), at.y());
        gdk::Rectangle::new(x, y, at.width(), at.height())
    }

    fn check_bracket(&self) {
        if self.loading.get() || self.deferring.get() {
            return;
        }
        let cursor = self.buffer.cursor_position();
        let open = (self.view.has_focus() && !self.buffer.has_selection())
            .then(|| markdown::open_link(&self.text(), cursor as usize))
            .flatten();
        self.report_bracket(open);
    }

    fn report_bracket(&self, open: Option<(usize, String)>) {
        if *self.bracket.borrow() == open {
            return;
        }
        self.bracket.replace(open.clone());
        if let Some(on_bracket) = &*self.on_bracket.borrow() {
            on_bracket(open.map(|(_, typed)| {
                let cursor = self.buffer.iter_at_offset(self.buffer.cursor_position());
                (typed, self.in_view(self.view.iter_location(&cursor)))
            }));
        }
    }

    /// The pointer is at a point of the view.
    fn point(&self, x: f64, y: f64) {
        let span = self.span_at(x, y);
        self.view
            .set_cursor_from_name(Some(if span.is_some() { "pointer" } else { "text" }));
        self.report_point(span);
    }

    fn report_point(&self, span: Option<Span>) {
        let link = span.and_then(|span| match span.style {
            Style::Link(target) => Some((target, span.start, span.end)),
            _ => None,
        });
        let start = link.as_ref().map(|&(_, start, _)| start);
        if self.pointed.replace(start) == start {
            return;
        }
        self.paint_pointed();
        self.view.queue_draw();
        if let Some(on_point) = &*self.on_point.borrow() {
            on_point(link.and_then(|(target, start, end)| {
                let first = self.rects(start, end).into_iter().next()?;
                Some((target, self.in_view(first)))
            }));
        }
    }

    /// Writes the words of the link pointed at in the colour that reads on the accent, which `draw_under` fills its
    /// pill with. Only a colour, so no line changes its height.
    fn paint_pointed(&self) {
        let (start, end) = self.buffer.bounds();
        self.buffer.remove_tag_by_name("pointed", &start, &end);
        let Some(at) = self.pointed.get() else { return };
        let spans = self.spans.borrow();
        let link = spans
            .iter()
            .find(|span| span.start == at && matches!(span.style, Style::Link(_)));
        if let Some(link) = link {
            self.buffer.apply_tag_by_name(
                "pointed",
                &self.buffer.iter_at_offset(link.start as i32),
                &self.buffer.iter_at_offset(link.end as i32),
            );
        }
    }

    /// Where the characters from `start` to `end` are, one rectangle for each display line they are on, in the text's
    /// coordinates.
    fn rects(&self, start: usize, end: usize) -> Vec<gdk::Rectangle> {
        // Not `iter_location`: it counts the hidden characters before a place on its line as shown ones.
        let cursor = |at: &gtk::TextIter| self.view.cursor_locations(Some(at)).0;
        let end = self.buffer.iter_at_offset(end as i32);
        let mut at = self.buffer.iter_at_offset(start as i32);
        let mut found = Vec::new();
        while at.offset() < end.offset() {
            let first = cursor(&at);
            let mut next = at;
            let wraps = self.view.forward_display_line(&mut next)
                && next.offset() > at.offset()
                && next.offset() <= end.offset();
            let right = if wraps {
                let mut last = next;
                last.backward_char();
                // The space a line wraps at is not of the words; a word broken there is, to its last letter.
                let letter = if last.char().is_whitespace() {
                    0
                } else {
                    self.view.iter_location(&last).width()
                };
                cursor(&last).x() + letter
            } else {
                cursor(&end).x()
            };
            found.push(gdk::Rectangle::new(
                first.x(),
                first.y(),
                (right - first.x()).max(0),
                first.height(),
            ));
            if !wraps {
                break;
            }
            at = next;
        }
        found
    }

    fn draw_under(&self, snapshot: &gtk::Snapshot) {
        let look = theme::look();
        let colours = tag_colours(&look.palette, &theme::now);
        let colour = |tag: &str, paint: Paint| {
            colours
                .iter()
                .find(|(name, how, _)| *name == tag && *how == paint)
                .and_then(|(_, _, colour)| gdk::RGBA::parse(colour).ok())
        };
        let (Some(pill), Some(bar)) = (
            colour("link", Paint::Background),
            colour("bullet", Paint::Foreground),
        ) else {
            return;
        };
        let fill = |x: f32, y: f32, width: f32, height: f32, radius: f32, colour: &gdk::RGBA| {
            let at = gtk::graphene::Rect::new(x, y, width, height);
            snapshot.push_rounded_clip(&gtk::gsk::RoundedRect::from_rect(at, radius));
            snapshot.append_color(colour, &at);
            snapshot.pop();
        };
        // The quote's bar, unbroken over the lines of one quote.
        let mut quote: Option<(i32, i32, i32)> = None;
        let mut left = 0;
        let bar_of = |(_, top, bottom): (i32, i32, i32), left: i32| {
            fill(
                left as f32,
                top as f32 - 2.5,
                3.0,
                (bottom - top) as f32 + 5.0,
                1.5,
                &bar,
            );
        };
        for span in self.spans.borrow().iter() {
            match span.style {
                Style::Link(_) | Style::Url(_) | Style::Tag => {
                    let pointed = matches!(span.style, Style::Link(_))
                        && self.pointed.get() == Some(span.start);
                    for at in self.rects(span.start, span.end) {
                        fill(
                            at.x() as f32 - 2.0,
                            at.y() as f32 - 2.0,
                            at.width() as f32 + 4.0,
                            at.height() as f32 + 4.0,
                            4.0,
                            // The accent is the quote bar's colour too.
                            if pointed { &bar } else { &pill },
                        );
                    }
                }
                Style::Quote => {
                    let from = self.buffer.iter_at_offset(span.start as i32);
                    let (y, height) = self.view.line_yrange(&from);
                    let words = self.view.iter_location(&from);
                    let top = words.y();
                    let beside = words.x() - QUOTE_INDENT;
                    quote = Some(match quote {
                        Some((line, first, _)) if line + 1 == from.line() => {
                            (from.line(), first, y + height)
                        }
                        other => {
                            if let Some(done) = other {
                                bar_of(done, left);
                            }
                            left = beside;
                            (from.line(), top, y + height)
                        }
                    });
                }
                _ => {}
            }
        }
        if let Some(done) = quote {
            bar_of(done, left);
        }
    }
}

fn space_tag(space: markdown::Space) -> &'static str {
    match space {
        markdown::Space::Gap => "gap",
        markdown::Space::NextTask => "next-task",
        markdown::Space::NextQuote => "next-quote",
    }
}

fn build_table(table: &Table) -> (gtk::Grid, Vec<gtk::Widget>) {
    let grid = gtk::Grid::new();
    grid.add_css_class("md-table");
    grid.set_can_target(false);
    grid.set_focusable(false);
    grid.set_halign(gtk::Align::Start);
    grid.set_valign(gtk::Align::Start);
    let columns = table.header.len() as i32;
    // Only where they cannot make a table wider than the note.
    let wide = columns <= 4;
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
            .width_request(match column {
                _ if !wide => -1,
                0 => COLUMNS.0,
                _ => COLUMNS.1,
            })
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
    // Of the 15 px text: 24, 19 and 16.5.
    for (name, scale) in [("h1", 1.6), ("h2", 19.0 / 15.0), ("h3", 1.1)] {
        let heading = tag(name);
        heading.set_scale(scale);
        heading.set_weight(600);
        heading.set_pixels_above_lines(GAP + 5);
    }
    tag("bold").set_weight(600);
    tag("italic").set_style(pango::Style::Italic);
    let code = tag("code");
    code.set_family(Some("Geist Mono, monospace"));
    // The bar and the space to the words; further from what is above it than a line of text.
    let quote = tag("quote");
    quote.set_left_margin(EDGE + QUOTE_INDENT);
    quote.set_pixels_above_lines(GAP + 8);
    tag("link");
    tag("tag");
    tag("hidden").set_invisible(true);
    // Syntax on the line being edited, dimmed by `tag_colours`.
    tag("marker");
    tag("bullet").set_weight(700);
    let checkbox = tag("checkbox");
    checkbox.set_family(Some("Geist Mono, monospace"));
    checkbox.set_weight(700);
    tag("done").set_strikethrough(true);
    // Find matches, used by the find bar. Made before the tags below: a match in what is drawn over stays unseen.
    tag("match");
    // Source that something is drawn over: the text stays, for the cursor and the selection, but in the colour of the
    // page (see `tag_colours`). Made after the tags above so it wins over their colours.
    // The `- [ ]` under a check box is spread to end where the task's words start (`fit_task_marks`).
    tag("drawn").set_scale(DRAWN_SCALE);
    tag("table");
    // The row under the header is only a line, which the header's cells draw.
    let rule = tag("rule");
    rule.set_scale(0.1);
    rule.set_pixels_above_lines(0);
    // Made after "quote" and the headings, so these win over their space.
    let gap = tag("gap");
    gap.set_scale(0.2);
    gap.set_pixels_above_lines(0);
    tag("next-task").set_pixels_above_lines(GAP + 4);
    tag("next-quote").set_pixels_above_lines(GAP);
    // The pointed-at link's words (`paint_pointed`). Made after "link", so its colour wins.
    tag("pointed");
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
        ("quote", Paint::Foreground, shade(&palette.text)),
    ];
    for name in ["link", "tag"] {
        colours.push((name, Paint::Foreground, shade(&palette.accent_text)));
        colours.push((name, Paint::Background, shade(&palette.accent_soft)));
    }
    for (name, colour) in [
        ("marker", &palette.text2),
        ("bullet", &palette.accent),
        ("checkbox", &palette.accent_text),
        ("done", &palette.text2),
    ] {
        colours.push((name, Paint::Foreground, shade(colour)));
    }
    for name in ["drawn", "table", "rule"] {
        colours.push((name, Paint::Foreground, shade(&palette.surface)));
    }
    colours.push(("pointed", Paint::Foreground, shade(&palette.on_accent)));
    colours.push(("match", Paint::Foreground, shade(&palette.accent_text)));
    colours.push(("match", Paint::Background, shade(&palette.accent_soft)));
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
            // A pill is drawn round, under the text (`draw_under`), where a tag could only fill a square.
            Paint::Background if matches!(name, "link" | "tag") => {}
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

    /// As the design draws a find: the others tinted. The one the bar is on is the selection (editor.css).
    #[test]
    fn a_match_is_tinted_with_the_accent() {
        let palette = autark_common::theme::Theme::default().palette();
        let colours = tag_colours(&palette, &str::to_owned);
        for (name, paint, colour) in [
            ("match", Paint::Foreground, &palette.accent_text),
            ("match", Paint::Background, &palette.accent_soft),
        ] {
            assert!(
                colours.contains(&(name, paint, colour.clone())),
                "{name} {paint:?}: {colours:?}"
            );
        }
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

#[cfg(test)]
mod widgets {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gtk::prelude::*;

    use super::{Editor, Placed, TASK_WORDS};

    /// Lets the text view lay its lines out.
    fn settle() {
        let context = gtk::glib::MainContext::default();
        for _ in 0..30 {
            while context.iteration(false) {}
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// The editor in a window of its own, with `text` loaded and the text focused.
    fn shown(text: &str) -> (Rc<Editor>, gtk::Window) {
        crate::load_css();
        let editor = Editor::new();
        let window = gtk::Window::builder()
            .default_width(640)
            .default_height(700)
            .child(&editor.widget)
            .build();
        window.add_css_class("notes");
        editor.load("N", text);
        window.present();
        editor.view.grab_focus();
        settle();
        (editor, window)
    }

    /// Looks up every pixel of the text the way GTK does for a pointer that moves, clicks or drags there. (A wrong
    /// lookup aborts the process.) Returns how many points had text under them.
    fn hit_everywhere(editor: &Editor) -> usize {
        let view = &editor.view;
        let (top, height) = view.line_yrange(&editor.buffer.end_iter());
        let mut hits = 0;
        for y in -20..top + height + 40 {
            let (line, line_top) = view.line_at_y(y);
            let (_, line_height) = view.line_yrange(&line);
            for x in [-10, 0, 30, 90, 250, 590, 2000] {
                for found in [
                    view.iter_at_location(x, y),
                    view.iter_at_position(x, y).map(|(at, _)| at),
                ]
                .into_iter()
                .flatten()
                {
                    hits += 1;
                    if (line_top..line_top + line_height).contains(&y) {
                        assert_eq!(found.line(), line.line(), "at {x},{y}");
                    }
                }
            }
        }
        hits
    }

    /// Markdown that is hidden must not stop a point of the note from being looked up: GTK aborts over the space
    /// under a line of text with hidden characters, depending on how long the lines after it are.
    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn every_point_of_a_note_with_hidden_markdown_can_be_pointed_at() {
        let notes = [
            "Intro.\n\n## This week\n\nText.",
            "Intro.\n\nSee [[Compost]]\n\nText.",
            "Intro.\n\n- [x] Turn the [[Compost]]\n- [ ] Stake\n\n> Water in the **morning**.\n\n```\ncode\n```\n\nThe last line, a long one.\n```\nx\n```",
            "# N\n\n| A | B |\n|---|---|\n| [[one]] | 2 |\n\n### *Small* `print` and https://example.org/a/long/address\nplain words follow here",
            // Thin empty lines, and tasks and quotes under one another.
            "Intro [[a]].\n\n\n> q\n> [[r]]\n\n- [ ] x\n- [ ] [[y]]\n\n## [[z]]\n\n| A |\n|---|\n| 1 |\n\nA [[b]].",
        ];
        for text in notes {
            let (editor, window) = shown(text);
            assert!(hit_everywhere(&editor) > 0, "{text:?}");
            gtk::prelude::GtkWindowExt::set_focus(&window, None::<&gtk::Widget>);
            settle();
            assert!(hit_everywhere(&editor) > 0, "{text:?} unfocused");
            window.destroy();
        }
    }

    /// What a hook was told, the names only.
    fn heard(hook: impl FnOnce(Box<dyn Fn(Placed)>)) -> Rc<RefCell<Vec<Option<String>>>> {
        let heard = Rc::new(RefCell::new(Vec::new()));
        let into = heard.clone();
        hook(Box::new(move |placed: Placed| {
            into.borrow_mut().push(placed.map(|(name, _)| name));
        }));
        heard
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_bracket_is_reported_as_it_is_typed_and_not_in_code() {
        let (editor, window) = shown("Text\n\n```\ncode\n```\n");
        let told = heard(|f| editor.connect_bracket(f));
        editor.buffer.place_cursor(&editor.buffer.iter_at_offset(4));
        editor.buffer.insert_at_cursor(" [[");
        editor.buffer.insert_at_cursor("Co");
        assert_eq!(*told.borrow(), [Some(String::new()), Some("Co".to_owned())]);
        editor.complete("Compost");
        assert!(editor.text().starts_with("Text [[Compost]]\n"));
        assert_eq!(editor.buffer.cursor_position(), 16);
        assert_eq!(told.borrow().last(), Some(&None));
        told.borrow_mut().clear();
        let code = editor.buffer.iter_at_line(3).expect("the code's line");
        editor.buffer.place_cursor(&code);
        editor.buffer.insert_at_cursor("[[x");
        assert!(told.borrow().is_empty(), "{told:?}");
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_link_under_the_pointer_is_reported_with_its_note() {
        let (editor, window) = shown("See [[Compost]] or https://example.org today.");
        let told = heard(|f| editor.connect_point(f));
        let over = |offset: i32| {
            let at = editor.buffer.iter_at_offset(offset);
            let at = editor.in_view(editor.view.iter_location(&at));
            let (x, y) = (at.x() + 1, at.y() + at.height() / 2);
            editor.point(x.into(), y.into());
        };
        over(7);
        over(8);
        // A web address is not a note.
        over(22);
        assert_eq!(*told.borrow(), [Some("Compost".to_owned()), None]);
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_links_pill_is_under_its_words_with_the_brackets_hidden() {
        // The second name wraps onto a second display line.
        for name in ["Compost", &"Compost heap ".repeat(9)] {
            let pill = |before: &str, after: &str| {
                let text = format!("Intro.\n\n{before}{name}{after} now.");
                let (editor, window) = shown(&text);
                let start = 8 + before.chars().count();
                let at = editor.rects(start, start + name.chars().count());
                window.destroy();
                at.iter()
                    .map(|at| (at.x(), at.y(), at.width(), at.height()))
                    .collect::<Vec<_>>()
            };
            assert_eq!(pill("See [[", "]]"), pill("See ", ""), "{name}");
        }
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_match_under_a_drawn_table_is_unseen_until_find_is_on_it() {
        let (editor, window) =
            shown("Bed one\n\n| Bed | Now |\n|---|---|\n| 1 | Kale |\n\n- [ ] Dig a bed");
        let under = |at: i32| {
            let tags = editor.buffer.iter_at_offset(at).tags();
            let names: Vec<_> = tags.iter().filter_map(|tag| tag.name()).collect();
            names.iter().any(|name| name == "table" || name == "drawn")
        };
        // The colour of what is drawn over (the page's own) wins over a match's.
        let tags = editor.buffer.tag_table();
        let priority = |name| tags.lookup(name).expect("a tag").priority();
        assert!(priority("match") < priority("table").min(priority("drawn")));
        // As from the find bar: the text does not have the keyboard.
        editor.title.grab_focus();
        settle();
        assert_eq!(editor.find("bed"), 3);
        assert!(under(11), "the table is drawn over its header");
        editor.select_match(1);
        assert!(!under(11), "the line Find is on shows what it holds");
        editor.select_match(0);
        assert!(under(11), "and it is drawn over again");
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_selection_is_filled_with_the_accent_only_while_find_looks() {
        let (editor, window) = shown("bed one, bed two");
        assert!(!editor.view.has_css_class("finding"));
        editor.find("bed");
        assert!(editor.view.has_css_class("finding"));
        editor.find("");
        assert!(!editor.view.has_css_class("finding"));
        window.destroy();
    }

    /// The cursor's top and bottom within what of the note is on screen, as the scrolled window shows it.
    fn cursor_on_screen(editor: &Editor) -> bool {
        let cursor = editor
            .buffer
            .iter_at_offset(editor.buffer.cursor_position());
        let at = editor.view.cursor_locations(Some(&cursor)).0;
        let (x, y) =
            editor
                .view
                .buffer_to_window_coords(gtk::TextWindowType::Widget, at.x(), at.y());
        let in_scroller = editor
            .view
            .compute_point(
                &editor.widget,
                &gtk::graphene::Point::new(x as f32, y as f32),
            )
            .expect("in the scrolled window");
        let top = f64::from(in_scroller.y());
        top >= 0.0 && top + f64::from(at.height()) <= f64::from(editor.widget.height())
    }

    /// A note longer than the window.
    fn long() -> String {
        "A line of the note.\n".repeat(200) + "needle"
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_long_note_stays_where_it_is_when_its_text_or_title_takes_the_keyboard() {
        let (editor, window) = shown(&long());
        let scrolled = editor.widget.vadjustment();
        gtk::prelude::GtkWindowExt::set_focus(&window, None::<&gtk::Widget>);
        editor.view.grab_focus();
        settle();
        assert_eq!(scrolled.value(), 0.0, "the text took the keyboard");
        scrolled.set_value(600.0);
        gtk::prelude::GtkWindowExt::set_focus(&window, None::<&gtk::Widget>);
        editor.view.grab_focus();
        settle();
        assert_eq!(scrolled.value(), 600.0, "and again, further down");
        editor.title.grab_focus();
        settle();
        assert_eq!(scrolled.value(), 0.0, "the title is brought into sight");
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_note_scrolls_to_keep_the_cursor_in_sight_and_to_show_a_match() {
        let (editor, window) = shown(&long());
        editor.buffer.place_cursor(&editor.buffer.end_iter());
        settle();
        assert!(cursor_on_screen(&editor), "moved to the end");
        for _ in 0..5 {
            editor.buffer.insert_at_cursor("\nmore");
        }
        settle();
        assert!(
            cursor_on_screen(&editor),
            "typed past the foot of the window"
        );
        editor.widget.vadjustment().set_value(0.0);
        // As from the find bar: the text does not have the keyboard.
        editor.title.grab_focus();
        assert_eq!(editor.find("needle"), 1);
        editor.select_match(0);
        settle();
        assert!(cursor_on_screen(&editor), "the match found");
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_match_far_down_a_very_long_note_just_opened_is_brought_into_sight() {
        let (editor, window) = shown("");
        let part = "## A heading\n\nA line of the note, long enough to go on to a second one in a window as narrow as this, and \
            then some more words.\n";
        editor.load("N", &(part.repeat(3000) + "needle"));
        // At once, before the lines above the match have been measured.
        assert_eq!(editor.find("needle"), 1);
        editor.select_match(0);
        for _ in 0..12 {
            settle();
        }
        assert!(cursor_on_screen(&editor), "the match found");
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_pointed_link_is_painted_until_the_pointer_or_the_text_moves() {
        let (editor, window) = shown("Intro.\n\nSee [[Compost]] now.");
        // The C of Compost.
        let at = editor.buffer.iter_at_offset(14);
        let painted = || {
            let tag = editor.buffer.tag_table().lookup("pointed").expect("a tag");
            editor.buffer.iter_at_offset(14).has_tag(&tag)
        };
        let line = editor.view.line_yrange(&at);
        let place = editor.in_view(editor.view.iter_location(&at));
        let point = || {
            editor.point(
                (place.x() + 1).into(),
                (place.y() + place.height() / 2).into(),
            )
        };
        point();
        assert!(painted());
        settle();
        assert_eq!(
            editor.view.line_yrange(&editor.buffer.iter_at_offset(14)),
            line
        );
        editor.point(0.0, 0.0);
        assert!(!painted());
        point();
        editor.buffer.insert_at_cursor("x");
        let tag = editor.buffer.tag_table().lookup("pointed").expect("a tag");
        assert!(!editor.buffer.iter_at_offset(15).has_tag(&tag));
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_tasks_words_start_where_they_are_drawn_and_its_tick_changes_only_its_mark() {
        let text = "Intro.\n\n- [ ] Stake the [[Tomatoes]]\n- [x] Turn";
        let (editor, window) = shown(text);
        let x = |line: i32, along: i32| {
            let mut at = editor.buffer.iter_at_line(line).expect("a line");
            at.forward_chars(along);
            editor.view.iter_location(&at).x()
        };
        for line in [2, 3] {
            let words = x(line, 6) - x(line, 0);
            assert!(
                (TASK_WORDS - 1..=TASK_WORDS + 1).contains(&words),
                "{words}"
            );
        }
        // The `[` of the first task.
        editor.set_checked(10, true);
        settle();
        assert_eq!(editor.text(), text.replacen("[ ]", "[x]", 1));
        window.destroy();
    }

    /// A table is drawn over its source, each row on the line of text it stands for.
    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_drawn_table_sits_on_its_lines() {
        let (editor, window) =
            shown("Intro.\n\n## Beds\n\n| Bed | Now |\n|---|---|\n| 1 | Kale |\n\nAfter.");
        let layer = editor.layer.borrow();
        let table = layer.tables.first().expect("a table");
        for (row, line) in [(0, 4), (2, 6)] {
            let cell = table.grid.child_at(0, row).expect("a cell");
            let at = cell
                .compute_point(&editor.view, &gtk::graphene::Point::new(0.0, 0.0))
                .expect("in the view");
            let iter = editor.buffer.iter_at_line(line).expect("a line");
            let text = editor.view.iter_location(&iter);
            let (_, y) =
                editor
                    .view
                    .buffer_to_window_coords(gtk::TextWindowType::Widget, 0, text.y());
            assert_eq!(at.y() as i32, y, "row {row}");
        }
        drop(layer);
        window.destroy();
    }
}
