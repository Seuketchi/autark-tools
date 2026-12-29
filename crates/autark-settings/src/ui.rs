//! The pieces every pane is made of, as the design draws them: a title, sections with a heading and an aside,
//! rounded groups of rows, and the controls that sit at a row's end.

use std::cell::{Cell, OnceCell};
use std::rc::Rc;

use gtk::prelude::*;

pub mod chain;
mod clamp;
mod kit;
pub mod live;

// The kit comes before the pages that use it.
#[allow(unused_imports)]
pub use kit::*;

thread_local! {
    static PUTTING_BACK: Cell<bool> = const { Cell::new(false) };
}

/// True while [`Slot::put_back`] shows a control's old value again, so its handler doesn't take it as a new choice.
pub fn putting_back() -> bool {
    PUTTING_BACK.get()
}

/// A control, kept once it is made, so that its own handler can put it back when a change didn't go through: the
/// password was cancelled or wrong, or the helper failed.
pub struct Slot<W: IsA<gtk::Widget>>(Rc<OnceCell<gtk::glib::WeakRef<W>>>);

impl<W: IsA<gtk::Widget>> Clone for Slot<W> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<W: IsA<gtk::Widget>> Default for Slot<W> {
    fn default() -> Self {
        Self(Rc::default())
    }
}

impl<W: IsA<gtk::Widget>> Slot<W> {
    pub fn set(&self, control: &W) {
        let _ = self.0.set(control.downgrade());
    }

    /// Runs `how` on the control (`set_active`, `set_selected`, `set_text`) without its handler taking that as a change.
    pub fn put_back(&self, how: impl FnOnce(&W)) {
        let Some(control) = self.0.get().and_then(|weak| weak.upgrade()) else {
            return;
        };
        PUTTING_BACK.set(true);
        how(&control);
        PUTTING_BACK.set(false);
    }
}

impl Slot<gtk::DropDown> {
    /// Selects `value` again in a drop-down that [`choice`] made from `options` with `current`.
    pub fn put_back_choice(&self, options: &[(&str, &str)], current: &str, value: &str) {
        if let Some(index) = listed(options, current)
            .iter()
            .position(|(known, _)| known == value)
        {
            self.put_back(|dropdown| dropdown.set_selected(index as u32));
        }
    }
}

/// Gives `widget` the name a screen reader speaks. A button that shows words already has them as its name, and
/// [`row`] names the control at its end after the row, so this is for what neither covers.
pub fn name(widget: &(impl IsA<gtk::Accessible> + IsA<gtk::Widget>), label: &str) {
    widget.update_property(&[gtk::accessible::Property::Label(label)]);
    // GTK labels a button by its words, and a dropdown by its choice, and reads that before the name.
    widget.reset_relation(gtk::AccessibleRelation::LabelledBy);
    widget.add_css_class(NAMED);
}

/// Says more than the name does, spoken after it.
pub fn describe(widget: &impl IsA<gtk::Accessible>, text: &str) {
    widget.update_property(&[gtk::accessible::Property::Description(text)]);
}

/// Marks a widget [`name`] was given, so its row leaves that name alone.
const NAMED: &str = "spoken";

pub fn title(text: &str, note: Option<&str>) -> gtk::Box {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let label = gtk::Label::new(Some(text));
    label.add_css_class("pane-title");
    label.set_xalign(0.0);
    column.append(&label);
    if let Some(note) = note {
        let label = gtk::Label::new(Some(note));
        label.add_css_class("pane-note");
        label.set_xalign(0.0);
        wrapping(&label);
        column.append(&label);
    }
    column
}

/// A heading with an optional note at the right, over whatever follows.
pub fn section(
    heading: &str,
    aside: Option<&gtk::Label>,
    body: &impl IsA<gtk::Widget>,
) -> gtk::Box {
    // Said before what is in it, so the touchpad's "Pointer speed" isn't taken for the mouse's.
    if let Some(body) = body.upcast_ref().downcast_ref::<gtk::Box>() {
        body.set_accessible_role(gtk::AccessibleRole::Group);
        body.update_property(&[gtk::accessible::Property::Label(heading)]);
    }
    let column = gtk::Box::new(gtk::Orientation::Vertical, 10);
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let label = gtk::Label::new(Some(heading));
    label.add_css_class("section-heading");
    label.set_xalign(0.0);
    label.set_hexpand(true);
    top.append(&label);
    if let Some(aside) = aside {
        aside.add_css_class("note");
        top.append(aside);
    }
    column.append(&top);
    column.append(body);
    column
}

/// A rounded group; rows are separated by hairlines. `group` is Settings' own name (Linen draws it);
/// `app-group` is the shared sheet's, which Frost draws.
pub fn group() -> gtk::Box {
    let group = gtk::Box::new(gtk::Orientation::Vertical, 0);
    group.add_css_class("group");
    group.add_css_class("app-group");
    group
}

/// A row: its label (and a note under it), then `end` at the right.
pub fn row(label: &str, note: Option<&str>, end: &impl IsA<gtk::Widget>) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 20);
    mark_row(&row);
    row.append(&row_label(label, note));
    end.set_valign(gtk::Align::Center);
    row.append(end);
    name_for_row(end.upcast_ref(), label);
    row
}

/// Speaks for what is at a row's end with the row's words: a control that shows none is named after the row, and a
/// button's own words ("Clear…") are followed by the row's, to say what they are about. One [`name`] was given keeps it.
fn name_for_row(end: &gtk::Widget, label: &str) {
    if end.has_css_class(NAMED) {
        return;
    }
    if end.is::<gtk::Switch>()
        || end.is::<gtk::DropDown>()
        || end.is::<gtk::Scale>()
        || end.is::<gtk::Entry>()
        || end.is::<gtk::LevelBar>()
        // A segmented pill is a group: its name is said before its buttons.
        || end.has_css_class("segmented")
    {
        name(end, label);
    } else if end.is::<gtk::Button>() {
        describe(end, label);
    } else {
        let mut child = end.first_child();
        while let Some(it) = child {
            name_for_row(&it, label);
            child = it.next_sibling();
        }
    }
}

/// Makes `widget` a row of a group, in Settings' name and the shared sheet's.
pub fn mark_row(widget: &impl IsA<gtk::Widget>) {
    widget.add_css_class("row");
    widget.add_css_class("app-row");
}

pub fn row_label(label: &str, note: Option<&str>) -> gtk::Box {
    let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
    text.set_hexpand(true);
    text.set_valign(gtk::Align::Center);
    let main = gtk::Label::new(Some(label));
    main.add_css_class("row-label");
    main.set_xalign(0.0);
    text.append(&main);
    if let Some(note) = note {
        let label = gtk::Label::new(Some(note));
        label.add_css_class("note");
        label.set_xalign(0.0);
        wrapping(&label);
        text.append(&label);
    }
    text
}

/// A small grey line. It wraps, so a long one is a taller row and never a wider window (V2).
pub fn note(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class("note");
    label.set_xalign(0.0);
    wrapping(&label);
    label
}

/// Lets `label` wrap, and keeps it on one line while there is room: its natural width is the whole text, and only a
/// squeeze (by the window, not by a neighbour's long note) breaks it, at a word or, for a path, anywhere (V10).
fn wrapping(label: &gtk::Label) {
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_natural_wrap_mode(gtk::NaturalWrapMode::None);
}

/// A value shown at a row's end, right-aligned and selectable.
pub fn value(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class("value");
    label.set_xalign(1.0);
    label.set_selectable(true);
    wrapping(&label);
    label.set_justify(gtk::Justification::Right);
    label
}

/// What a switch's `changed` gives back: nothing, or whether the change went through.
pub trait Taken {
    fn taken(&self) -> bool;
}

impl Taken for () {
    fn taken(&self) -> bool {
        true
    }
}

impl Taken for bool {
    fn taken(&self) -> bool {
        *self
    }
}

/// Reports `result` and says whether it went through: what a switch that saves gives back.
pub fn kept(result: Result<(), String>, report: impl Fn(Result<(), String>)) -> bool {
    let ok = result.is_ok();
    report(result);
    ok
}

/// A switch that calls `changed` when flipped by hand. When `changed` says the change didn't go through (a file that
/// couldn't be saved), the switch goes back, so it never shows a setting that isn't so.
pub fn switch<T: Taken>(on: bool, changed: impl Fn(bool) -> T + 'static) -> gtk::Switch {
    let switch = gtk::Switch::new();
    switch.set_active(on);
    switch.set_valign(gtk::Align::Center);
    let undoing = Rc::new(std::cell::Cell::new(false));
    switch.connect_state_set(move |switch, on| {
        if undoing.get() || putting_back() {
            return gtk::glib::Propagation::Proceed;
        }
        if !changed(on).taken() {
            // Once this flip is over; flipping back changes nothing.
            let (switch, undoing) = (switch.downgrade(), undoing.clone());
            gtk::glib::idle_add_local_once(move || {
                if let Some(switch) = switch.upgrade() {
                    undoing.set(true);
                    switch.set_active(!on);
                    undoing.set(false);
                }
            });
        }
        gtk::glib::Propagation::Proceed
    });
    switch
}

/// Puts a pane's error line right under its title, and scrolls up to it whenever it shows, so a failed change is
/// seen even from the bottom of a long pane.
pub fn status_at_top(column: &gtk::Box, status: &gtk::Label) {
    if status.parent().is_some() {
        status.unparent();
    }
    column.insert_child_after(status, column.first_child().as_ref());
    let show = |status: &gtk::Label| {
        if !status.is_visible() {
            return;
        }
        if let Some(scrolled) = status
            .ancestor(gtk::ScrolledWindow::static_type())
            .and_downcast::<gtk::ScrolledWindow>()
        {
            scrolled.vadjustment().set_value(0.0);
        }
    };
    status.connect_visible_notify(show);
    status.connect_label_notify(show);
}

/// `options`, and `current` at the end when it isn't one of them, under its own words: a value set by hand shows as
/// itself, not as another that would then look chosen.
pub fn listed(options: &[(&str, &str)], current: &str) -> Vec<(String, String)> {
    let mut all: Vec<(String, String)> = options
        .iter()
        .map(|(value, label)| (value.to_string(), label.to_string()))
        .collect();
    if !current.is_empty() && !options.iter().any(|(value, _)| *value == current) {
        all.push((current.to_owned(), current.to_owned()));
    }
    all
}

/// A drop-down of `(value, label)` choices with `current` selected; `current` is added when it isn't listed (see
/// [`listed`]). What `changed` gives back is not used.
pub fn choice<T>(
    options: &[(&str, &str)],
    current: &str,
    changed: impl Fn(&str) -> T + 'static,
) -> gtk::DropDown {
    let all = listed(options, current);
    let labels: Vec<&str> = all.iter().map(|(_, label)| label.as_str()).collect();
    let dropdown = gtk::DropDown::from_strings(&labels);
    dropdown.add_css_class("choice");
    if let Some(index) = all.iter().position(|(value, _)| *value == current) {
        dropdown.set_selected(index as u32);
    }
    let values: Vec<String> = all.into_iter().map(|(value, _)| value).collect();
    dropdown.connect_selected_notify(move |dropdown| {
        if putting_back() {
            return;
        }
        if let Some(value) = values.get(dropdown.selected() as usize) {
            let _ = changed(value);
        }
    });
    dropdown
}

/// Buttons in a pill, one pressed at a time.
pub fn segmented<T>(
    options: &[(&str, &str)],
    current: &str,
    changed: impl Fn(&str) -> T + 'static,
) -> gtk::Box {
    let bar = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .accessible_role(gtk::AccessibleRole::Group)
        .build();
    bar.add_css_class("segmented");
    bar.add_css_class("app-segmented");
    let changed = Rc::new(changed);
    let mut first: Option<gtk::ToggleButton> = None;
    for (value, label) in options {
        let button = gtk::ToggleButton::with_label(label);
        button.set_active(*value == current);
        button.set_group(first.as_ref());
        let (value, changed) = (value.to_string(), changed.clone());
        button.connect_toggled(move |button| {
            if button.is_active() {
                let _ = changed(&value);
            }
        });
        first.get_or_insert(button.clone());
        bar.append(&button);
    }
    bar
}

/// Presses the button at `index` of a [`segmented`] choice, or lets all of them up.
pub fn press(pill: &gtk::Box, index: Option<usize>) {
    let mut next = pill.first_child();
    let mut at = 0;
    while let Some(button) = next {
        next = button.next_sibling();
        if let Ok(button) = button.downcast::<gtk::ToggleButton>() {
            if index == Some(at) {
                button.set_active(true);
            } else if index.is_none() {
                button.set_active(false);
            }
        }
        at += 1;
    }
}

/// A slider with words at either end; `changed` fires as it moves.
pub fn slider(
    min: f64,
    max: f64,
    step: f64,
    value: f64,
    left: &str,
    right: &str,
    changed: impl Fn(f64) + 'static,
) -> gtk::Box {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    if !left.is_empty() {
        line.append(&slider_end(left, 1.0));
    }
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, min, max, step);
    scale.set_value(value);
    // The design's 168 px track, and the sheet's 12 beside each end of it.
    scale.set_width_request(192);
    scale.set_draw_value(false);
    wheel_needs_focus(&scale);
    scale.connect_value_changed(move |scale| changed(scale.value()));
    line.append(&scale);
    if !right.is_empty() {
        line.append(&slider_end(right, 0.0));
    }
    line
}

/// How many characters wide the words at a slider's ends are, so every slider's track starts and ends at the same
/// place whatever its words (V30).
const SLIDER_END_CHARS: i32 = 7;

/// A word at one end of a slider: one width for all, set against the track.
fn slider_end(text: &str, xalign: f32) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class("note");
    label.set_xalign(xalign);
    label.set_width_chars(SLIDER_END_CHARS);
    label.set_valign(gtk::Align::Center);
    label
}

/// Makes the mouse wheel over `scale` scroll the page behind it, unless the slider has the keyboard focus (a click or
/// a Tab put it there): GTK sliders take the wheel, so scrolling a pane with the pointer over one would change it (S49).
pub fn wheel_needs_focus(scale: &gtk::Scale) {
    // Not `DISCRETE`: a touchpad's smooth scrolling comes with fractions of a step, and moves the page the same way
    // (a scrolled window scales the delta alike for both).
    let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
    wheel.connect_scroll({
        let scale = scale.downgrade();
        move |_, _, dy| {
            let Some(scale) = scale.upgrade() else {
                return gtk::glib::Propagation::Proceed;
            };
            if scale.is_focus() {
                return gtk::glib::Propagation::Proceed;
            }
            scroll_page_by(&scale, dy);
            gtk::glib::Propagation::Stop
        }
    });
    scale.add_controller(wheel);
}

/// Moves the scrolled window around `widget` by `steps` wheel clicks, as much as it would for a wheel over plain text.
fn scroll_page_by(widget: &impl IsA<gtk::Widget>, steps: f64) {
    let Some(scrolled) = widget
        .ancestor(gtk::ScrolledWindow::static_type())
        .and_downcast::<gtk::ScrolledWindow>()
    else {
        return;
    };
    let page = scrolled.vadjustment();
    // GTK's own step for one click: the page size to the two thirds.
    let distance = steps * page.page_size().powf(2.0 / 3.0);
    let top = (page.value() + distance).clamp(
        page.lower(),
        (page.upper() - page.page_size()).max(page.lower()),
    );
    page.set_value(top);
}

pub fn button(label: &str, clicked: impl Fn(&gtk::Button) + 'static) -> gtk::Button {
    let button = gtk::Button::with_label(label);
    button.add_css_class("small");
    button.set_valign(gtk::Align::Center);
    button.connect_clicked(clicked);
    button
}

/// Removes every child of a box.
pub fn clear(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

/// The least width a pane asks of the window, in px: with the sidebar's 252, a window of 640 (half a 1.5-scaled screen).
const PANE_MIN_WIDTH: i32 = 380;

/// The widest a pane's column is: the design's cards, 620, and 40 of padding each side (settings.css's `.page`).
const SHEET_WIDTH: i32 = 620 + 2 * 40;

/// The pane's content in a scrolled column, as every pane is laid out.
pub fn page() -> (gtk::ScrolledWindow, gtk::Box) {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 20);
    column.add_css_class("page");
    // The pane's width is the window's, never its own: with `Never` the stack asks for the widest pane built so far,
    // and the window grows to it and stays (V2). Wrapped text gives way; whatever can't (a wide control) scrolls
    // sideways, over the content, instead of pushing the window out. Small enough for half a screen (V16).
    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .min_content_width(PANE_MIN_WIDTH)
        .propagate_natural_width(false)
        .child(&clamp::clamp(&column, SHEET_WIDTH))
        .vexpand(true)
        .build();
    (scrolled, column)
}

/// A message under a pane's title when its service isn't there.
pub fn unavailable(column: &gtk::Box, text: &str) {
    let label = note(text);
    label.add_css_class("unavailable");
    label.set_wrap(true);
    column.append(&label);
}

/// A short text field; `commit` gets its text on Enter or when focus leaves, if it was edited since it last took it,
/// and says whether it took it. Clicking through a field without typing commits nothing.
pub fn field(text: &str, width: i32, commit: impl Fn(&str) -> bool + 'static) -> gtk::Entry {
    let entry = gtk::Entry::builder()
        .text(text)
        .width_chars(width)
        .max_width_chars(width)
        .valign(gtk::Align::Center)
        .build();
    entry.add_css_class("field");
    // A placeholder is shown whole ("Longitude" in a box of 7), whatever width the caller asked for.
    entry.connect_placeholder_text_notify(move |entry| {
        let wanted = entry
            .placeholder_text()
            .map_or(0, |text| text.chars().count() as i32 + 2);
        entry.set_width_chars(width.max(wanted));
        entry.set_max_width_chars(width.max(wanted));
    });
    let edited = Rc::new(Cell::new(false));
    entry.connect_changed({
        let edited = edited.clone();
        move |_| {
            if !putting_back() {
                edited.set(true);
            }
        }
    });
    let commit = Rc::new(move |entry: &gtk::Entry| {
        if !edited.get() {
            return;
        }
        if commit(&entry.text()) {
            edited.set(false);
            entry.remove_css_class("invalid");
        } else {
            entry.add_css_class("invalid");
        }
    });
    entry.connect_activate({
        let commit = commit.clone();
        move |entry| commit(entry)
    });
    let focus = gtk::EventControllerFocus::new();
    focus.connect_leave({
        let entry = entry.downgrade();
        move |_| {
            if let Some(entry) = entry.upgrade() {
                commit(&entry);
            }
        }
    });
    entry.add_controller(focus);
    entry
}

/// A call waiting to run, and its timer.
type Waiting = Option<(gtk::glib::JoinHandle<()>, Box<dyn FnOnce()>)>;

/// A timer on this thread's own main context, which is the default one except under a test.
fn after(delay: std::time::Duration, run: impl FnOnce() + 'static) -> gtk::glib::JoinHandle<()> {
    // Counted from now: the future is first polled on the loop's next turn.
    let due = std::time::Instant::now() + delay;
    gtk::glib::spawn_future_local(async move {
        gtk::glib::timeout_future(due.saturating_duration_since(std::time::Instant::now())).await;
        run();
    })
}

/// Runs only the last of a burst of calls, `delay` after it: a slider's moves become one write.
#[derive(Clone, Default)]
pub struct Debounce(Rc<std::cell::RefCell<Waiting>>);

impl Debounce {
    /// One whose waiting call is made at once when the window closes (see [`flush_pending`]): for saves, so a
    /// change made just before closing isn't lost.
    pub fn saving() -> Self {
        let debounce = Self::default();
        let slot = Rc::downgrade(&debounce.0);
        on_close(move || {
            if let Some(slot) = slot.upgrade() {
                Debounce(slot).flush();
            }
        });
        debounce
    }

    pub fn run<T>(&self, delay: std::time::Duration, run: impl FnOnce() -> T + 'static) {
        if let Some((pending, _)) = self.0.borrow_mut().take() {
            pending.abort();
        }
        let slot = self.0.clone();
        let id = after(delay, move || {
            // It has fired, so its timer is not there to remove.
            let waiting = slot.borrow_mut().take();
            if let Some((_, run)) = waiting {
                run();
            }
        });
        *self.0.borrow_mut() = Some((
            id,
            Box::new(move || {
                let _ = run();
            }),
        ));
    }

    /// Runs `run` `delay` after the first of a burst of calls, and again after the next `delay` while calls keep
    /// coming: a list that changes all the time is still shown, at most once a `delay`. A call while one waits only
    /// changes what is run.
    pub fn at_most<T>(&self, delay: std::time::Duration, run: impl FnOnce() -> T + 'static) {
        let run: Box<dyn FnOnce()> = Box::new(move || {
            let _ = run();
        });
        if let Some((_, waiting)) = self.0.borrow_mut().as_mut() {
            *waiting = run;
            return;
        }
        let slot = self.0.clone();
        let id = after(delay, move || {
            let waiting = slot.borrow_mut().take();
            if let Some((_, run)) = waiting {
                run();
            }
        });
        *self.0.borrow_mut() = Some((id, run));
    }

    /// Makes the waiting call now, if there is one.
    pub fn flush(&self) {
        let waiting = self.0.borrow_mut().take();
        if let Some((id, run)) = waiting {
            id.abort();
            run();
        }
    }
}

thread_local! {
    /// What to put through before the window goes: the pending saves.
    static ON_CLOSE: std::cell::RefCell<Vec<Box<dyn Fn()>>> = std::cell::RefCell::default();
}

/// Has `flush` run when the window closes.
pub fn on_close(flush: impl Fn() + 'static) {
    ON_CLOSE.with(|all| all.borrow_mut().push(Box::new(flush)));
}

/// Puts every pending save through at once: the window is closing, and a timer would never fire.
pub fn flush_pending() {
    let all = ON_CLOSE.with(|all| std::mem::take(&mut *all.borrow_mut()));
    for flush in &all {
        flush();
    }
    // Kept for the next window, if the app stays.
    ON_CLOSE.with(|kept| {
        let mut kept = kept.borrow_mut();
        let added = std::mem::take(&mut *kept);
        *kept = all;
        kept.extend(added);
    });
}

/// Rebuilds a page's `containers` with `build`, giving keyboard focus back to the control of the same widget
/// name (set on the controls that should keep it) or, when that control is gone, to nothing rather than to
/// whatever GTK picks, where a stray Enter would set it off.
pub fn rebuild_keeping_focus(containers: &[&gtk::Box], build: impl FnOnce()) {
    let root = containers.first().and_then(|container| container.root());
    let inside = |widget: &gtk::Widget| {
        containers
            .iter()
            .any(|container| widget.is_ancestor(*container))
    };
    let focused = root
        .as_ref()
        .and_then(|root| root.focus())
        .filter(inside)
        .and_then(|widget| {
            std::iter::successors(Some(widget), |widget| widget.parent())
                .find(|widget| widget.widget_name().contains(':'))
                .map(|widget| widget.widget_name())
        });
    build();
    let Some(name) = focused else { return };
    match containers
        .iter()
        .find_map(|container| named(container.upcast_ref(), &name))
    {
        Some(widget) => {
            widget.grab_focus();
        }
        None => {
            if let Some(window) = root.and_downcast::<gtk::Window>() {
                GtkWindowExt::set_focus(&window, None::<&gtk::Widget>);
            }
        }
    }
}

/// The descendant of `root` with this widget name.
fn named(root: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
    if root.widget_name() == name {
        return Some(root.clone());
    }
    std::iter::successors(root.first_child(), |child| child.next_sibling())
        .find_map(|child| named(&child, name))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    /// Runs `test` with a main context of its own: the default one holds other tests' sources, which only their own
    /// threads may run.
    fn in_own_context(test: impl FnOnce(&gtk::glib::MainContext)) {
        let context = gtk::glib::MainContext::new();
        context
            .with_thread_default(|| test(&context))
            .expect("a context of this thread's own");
    }

    /// Calls every 50 ms for 1.2 s: the debounce never runs, the throttle runs at least twice.
    #[test]
    fn a_throttle_keeps_running_while_calls_keep_coming_where_a_debounce_would_wait_forever() {
        use std::time::{Duration, Instant};
        in_own_context(|context| {
            let count = |throttle: bool| {
                let runs = Rc::new(Cell::new(0));
                let later = super::Debounce::default();
                let start = Instant::now();
                while start.elapsed() < Duration::from_millis(1200) {
                    let runs = runs.clone();
                    let bump = move || runs.set(runs.get() + 1);
                    if throttle {
                        later.at_most(Duration::from_millis(500), bump);
                    } else {
                        later.run(Duration::from_millis(150), bump);
                    }
                    let step = Instant::now();
                    while step.elapsed() < Duration::from_millis(50) {
                        context.iteration(false);
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
                runs.get()
            };
            assert_eq!(count(false), 0);
            assert!(count(true) >= 2);
        });
    }

    #[test]
    fn closing_puts_a_waiting_save_through_once() {
        in_own_context(|context| {
            let saves = Rc::new(Cell::new(0));
            let debounce = Debounce::saving();
            debounce.run(std::time::Duration::from_secs(60), {
                let saves = saves.clone();
                move || saves.set(saves.get() + 1)
            });
            flush_pending();
            assert_eq!(saves.get(), 1);
            // The timer is gone with it, and a second close has nothing left to do.
            flush_pending();
            while context.iteration(false) {}
            assert_eq!(saves.get(), 1);
            // A plain one (a refresh, say) waits for its timer.
            let plain = Debounce::default();
            plain.run(std::time::Duration::from_millis(1), {
                let saves = saves.clone();
                move || saves.set(saves.get() + 10)
            });
            flush_pending();
            assert_eq!(saves.get(), 1);
            std::thread::sleep(std::time::Duration::from_millis(5));
            while context.iteration(false) {}
            assert_eq!(saves.get(), 11);
        });
    }

    #[test]
    fn a_value_that_is_not_listed_is_added_as_itself() {
        let fonts = [
            ("Geist Mono", "Geist Mono"),
            ("monospace", "System monospace"),
        ];
        let all = listed(&fonts, "JetBrains Mono");
        assert_eq!(all.len(), 3);
        assert_eq!(
            all[2],
            ("JetBrains Mono".to_owned(), "JetBrains Mono".to_owned())
        );
        // A listed one, or none at all, adds nothing.
        assert_eq!(listed(&fonts, "monospace").len(), 2);
        assert_eq!(listed(&fonts, "").len(), 2);
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn a_drop_down_shows_its_unlisted_value_and_a_put_back_runs_no_handler() {
        gtk::init().expect("a display");
        let calls = Rc::new(RefCell::new(Vec::<String>::new()));
        let options = [("1000", "1,000 lines"), ("10000", "10,000 lines")];
        let dropdown = choice(&options, "5000", {
            let calls = calls.clone();
            move |value| calls.borrow_mut().push(value.to_owned())
        });
        assert_eq!(dropdown.selected(), 2, "5000 shows as itself");
        let slot = Slot::default();
        slot.set(&dropdown);
        dropdown.set_selected(0);
        slot.put_back_choice(&options, "5000", "5000");
        assert_eq!(dropdown.selected(), 2);
        assert_eq!(*calls.borrow(), ["1000"], "putting back chose nothing");
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn a_field_clicked_through_without_typing_commits_nothing() {
        gtk::init().expect("a display");
        let commits = Rc::new(Cell::new(0));
        let entry = field("9.9.9.9", 20, {
            let commits = commits.clone();
            move |_| {
                commits.set(commits.get() + 1);
                true
            }
        });
        entry.emit_activate();
        assert_eq!(commits.get(), 0, "unchanged text is not applied");
        let empty = field("", 20, |text| !text.is_empty());
        empty.emit_activate();
        assert!(
            !empty.has_css_class("invalid"),
            "an empty box clicked through isn't marked"
        );
        entry.set_text("1.1.1.1");
        entry.emit_activate();
        assert_eq!(commits.get(), 1);
        entry.emit_activate();
        assert_eq!(commits.get(), 1, "taken already");
        // A put back isn't an edit either.
        let slot = Slot::default();
        slot.set(&entry);
        slot.put_back(|entry: &gtk::Entry| entry.set_text("9.9.9.9"));
        entry.emit_activate();
        assert_eq!(commits.get(), 1);
    }

    /// V2: a pane asks the window for the same width whatever it holds, and a long note wraps instead of widening it.
    #[test]
    #[ignore = "needs a display"]
    fn a_pane_asks_for_the_same_width_whatever_it_holds() {
        gtk::init().expect("a display");
        let width = |build: &dyn Fn(&gtk::Box)| {
            let (scrolled, column) = page();
            build(&column);
            scrolled.measure(gtk::Orientation::Horizontal, -1).0
        };
        let empty = width(&|_| {});
        let long =
            "A long sentence that says a great deal about what this does and why. ".repeat(6);
        let wide = width(&|column| {
            let group = group();
            group.append(&row(
                "A label",
                Some(&long),
                &value("/home/someone/a/very/long/path/to/a/file"),
            ));
            column.append(&group);
            column.append(&note(&long));
            // A control that cannot shrink, like a wide row of cards, scrolls; it does not widen the window.
            let wide = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            wide.set_size_request(1500, 10);
            column.append(&wide);
        });
        assert_eq!(
            empty, wide,
            "the pane's minimum width is its own, not its content's"
        );
        assert!(
            wide + 252 <= 640,
            "{wide} + the sidebar fits half of a 1.5-scaled screen"
        );
    }

    /// V10: a short value stays on one line beside a long note.
    #[test]
    #[ignore = "needs a display"]
    fn a_short_value_is_not_broken_over_two_lines_beside_a_long_note() {
        gtk::init().expect("a display");
        let long =
            "A long sentence that says a great deal about what this does and why. ".repeat(6);
        let end = value("Autark 0.1");
        let row = row("Version", Some(&long), &end);
        let holder = gtk::Window::new();
        holder.set_default_size(708, 300);
        holder.set_child(Some(&row));
        holder.present();
        // Until the compositor has given the window its size.
        settle(300);
        let one_line = end.layout().line_count() == 1;
        let whole = end.measure(gtk::Orientation::Horizontal, -1).1;
        assert!(one_line, "'Autark 0.1' is on one line");
        assert!(
            end.width() >= whole,
            "it got its whole width ({} of {whole})",
            end.width()
        );
        holder.close();
    }

    /// V30: a placeholder is shown whole, whatever width the caller asked for.
    #[test]
    #[ignore = "needs a display"]
    fn a_placeholder_is_not_cut() {
        gtk::init().expect("a display");
        let entry = field("", 7, |_| true);
        entry.set_placeholder_text(Some("Längdgrad"));
        let wanted = entry.placeholder_text().unwrap().chars().count() as i32;
        assert!(
            entry.width_chars() >= wanted,
            "room for all {wanted} letters"
        );
    }

    /// Every control under `root` a screen reader would have no name for, as "Type .css .classes in "words"", in
    /// tree order. Hidden ones count: they will be shown.
    pub(crate) mod tree {
        use gtk::prelude::*;

        /// Whether anything inside `widget` shows words, which a button takes as its name.
        fn has_words(widget: &gtk::Widget) -> bool {
            std::iter::successors(widget.first_child(), |child| child.next_sibling()).any(|child| {
                child
                    .downcast_ref::<gtk::Label>()
                    .is_some_and(|label| label.label().chars().any(char::is_alphanumeric))
                    || has_words(&child)
            })
        }

        /// Whether a screen reader has a name for this control: one it was given, or the words it shows.
        fn spoken(widget: &gtk::Widget) -> bool {
            // What GTK holds for the screen reader, however it was set.
            if gtk::test_accessible_has_property(widget, gtk::AccessibleProperty::Label) {
                return true;
            }
            let words = |label: Option<gtk::glib::GString>| {
                label.is_some_and(|label| label.chars().any(char::is_alphanumeric))
                    || has_words(widget)
            };
            if let Some(button) = widget.downcast_ref::<gtk::Button>() {
                return words(button.label());
            }
            if let Some(check) = widget.downcast_ref::<gtk::CheckButton>() {
                return words(check.label());
            }
            widget.is::<gtk::ListBoxRow>() && has_words(widget)
        }

        fn is_control(widget: &gtk::Widget) -> bool {
            // A drawing that answers the pointer or the keys is a control too.
            let drawn = widget.is::<gtk::DrawingArea>() && widget.is_focusable();
            drawn
                || widget.is::<gtk::Button>()
                || widget.is::<gtk::MenuButton>()
                || widget.is::<gtk::CheckButton>()
                || widget.is::<gtk::SearchEntry>()
                || widget.is::<gtk::Entry>()
                || widget.is::<gtk::PasswordEntry>()
                || widget.is::<gtk::TextView>()
                || widget.is::<gtk::SpinButton>()
                || widget.is::<gtk::Scale>()
                || widget.is::<gtk::ProgressBar>()
                || widget.is::<gtk::LevelBar>()
                || widget.is::<gtk::Switch>()
                || widget.is::<gtk::DropDown>()
                || widget.is::<gtk::ListBoxRow>()
        }

        /// Controls whose children are GTK's own parts, which it names itself.
        fn is_whole(widget: &gtk::Widget) -> bool {
            widget.is::<gtk::WindowControls>()
                || widget.is::<gtk::DropDown>()
                || widget.is::<gtk::SearchEntry>()
                || widget.is::<gtk::PasswordEntry>()
                || widget.is::<gtk::SpinButton>()
                || widget.is::<gtk::MenuButton>()
                // The file picker a "Choose…" button opens: GTK's own, all of it.
                || widget.type_().name().starts_with("GtkFileChooser")
        }

        pub fn unnamed(root: &gtk::Widget) -> Vec<String> {
            let mut found = Vec::new();
            let mut walk = vec![root.clone()];
            while let Some(widget) = walk.pop() {
                if is_control(&widget) && !spoken(&widget) {
                    found.push(format!(
                        "{} .{} after {:?}",
                        widget.type_().name(),
                        widget.css_classes().join("."),
                        words_before(&widget)
                    ));
                }
                // GTK reads LABELLED_BY before the name, so a named widget must have none.
                if widget.has_css_class(super::super::NAMED)
                    && gtk::test_accessible_has_relation(
                        &widget,
                        gtk::AccessibleRelation::LabelledBy,
                    )
                {
                    found.push(format!(
                        "{} keeps LABELLED_BY over its name, .{} after {:?}",
                        widget.type_().name(),
                        widget.css_classes().join("."),
                        words_before(&widget)
                    ));
                }
                if is_whole(&widget) {
                    continue;
                }
                let mut child = widget.last_child();
                while let Some(it) = child {
                    child = it.prev_sibling();
                    walk.push(it);
                }
            }
            found
        }

        /// The nearest words above `widget`, to tell which one a failure means.
        fn words_before(widget: &gtk::Widget) -> Option<String> {
            fn first(widget: &gtk::Widget) -> Option<String> {
                if let Some(label) = widget.downcast_ref::<gtk::Label>()
                    && !label.label().is_empty()
                {
                    return Some(label.label().to_string());
                }
                std::iter::successors(widget.first_child(), |child| child.next_sibling())
                    .find_map(|child| first(&child))
            }
            std::iter::successors(widget.parent(), |parent| parent.parent())
                .find_map(|it| first(&it))
        }
    }

    pub fn settle(ms: u64) {
        let context = gtk::glib::MainContext::default();
        let until = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        while std::time::Instant::now() < until {
            context.iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// The words of a button that asks for more before it does anything (a dialog, or fields in the pane): they end in
    /// "…", as the desktop's buttons do, or are one of the few that say it another way.
    fn asks(label: &str) -> bool {
        label.ends_with('…') || label.starts_with("Add ") || label == "Set"
    }

    /// The buttons now on screen under `root` that [`asks`] picks, by their words.
    fn askers(root: &gtk::Widget) -> Vec<(String, gtk::Button)> {
        all_under(root)
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
            .filter(|button| button.is_mapped() && button.is_sensitive())
            .filter_map(|button| Some((button.label()?.to_string(), button)))
            .filter(|(label, _)| asks(label))
            .collect()
    }

    /// Why a test that presses buttons must not run here, going by the environment, if it must not.
    fn not_the_sandbox(var: impl Fn(&str) -> String) -> Option<String> {
        if !var("XDG_RUNTIME_DIR").starts_with("/tmp/lk.") {
            return Some("not the sandbox's runtime folder".into());
        }
        if !var("HOME").starts_with("/tmp") {
            return Some(format!("not a throwaway HOME: {}", var("HOME")));
        }
        let bus = var("DBUS_SYSTEM_BUS_ADDRESS");
        (!(bus.starts_with("unix:path=/tmp/") || bus == "unix:path=/nonexistent"))
            .then(|| format!("a real system bus: {bus:?}"))
    }

    /// A Broadway display leaves the session bus the desktop's own, so only the fake laptop will do.
    #[test]
    fn buttons_are_pressed_in_the_sandbox_only() {
        let env = |backend: &'static str, runtime: &'static str| {
            move |name: &str| {
                match name {
                    "GDK_BACKEND" => backend,
                    "XDG_RUNTIME_DIR" => runtime,
                    "HOME" => "/tmp/home",
                    "DBUS_SYSTEM_BUS_ADDRESS" => "unix:path=/tmp/dbus-fake",
                    _ => "",
                }
                .to_owned()
            }
        };
        assert_eq!(not_the_sandbox(env("wayland", "/tmp/lk.abc")), None);
        assert!(not_the_sandbox(env("broadway", "/run/user/1000")).is_some());
    }

    /// #82 G32. Opens the real window on every pane and presses every button that asks for more, so it only runs on the
    /// fake laptop: `tests/look/settings.sh test every_control`.
    #[test]
    #[ignore = "needs the fake laptop's sandbox"]
    fn every_control_in_every_pane_has_a_name() {
        let var = |name: &str| std::env::var(name).unwrap_or_default();
        if let Some(why) = not_the_sandbox(var) {
            panic!("this test presses buttons and opens windows: {why}");
        }
        gtk::init().expect("a private display");
        crate::load_css();
        // A button's words are its LABELLED_BY, which would be read instead of the name.
        let worded = gtk::Button::with_label("Forget");
        super::name(&worded, "Forget Home");
        assert!(
            !gtk::test_accessible_has_relation(&worded, gtk::AccessibleRelation::LabelledBy),
            "a named button is still labelled by its own words"
        );
        let app = gtk::Application::builder()
            .application_id("org.autark.SettingsTreeTest")
            .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gtk::gio::Cancellable::NONE).expect("register");
        let shell = crate::window::Shell::new(&app);
        shell.window.present();
        let window = shell.window.upcast_ref::<gtk::Widget>();
        let mut missing = Vec::new();
        let mut opened = Vec::new();
        for pane in crate::panes::PANES {
            shell.show(pane.id);
            settle(400);
            let found = tree::unnamed(window);
            missing.extend(found.into_iter().map(|it| format!("{}: {it}", pane.id)));
            // What is built later: the dialogs a button opens, and fields it adds. One button of each wording.
            let mut wordings: Vec<String> =
                askers(window).into_iter().map(|(label, _)| label).collect();
            wordings.dedup();
            for wording in wordings {
                shell.show(pane.id);
                settle(400);
                let Some((_, button)) = askers(window).into_iter().find(|(it, _)| *it == wording)
                else {
                    continue;
                };
                button.emit_clicked();
                settle(400);
                let dialogs: Vec<gtk::Window> = gtk::Window::list_toplevels()
                    .into_iter()
                    .filter_map(|top| top.downcast::<gtk::Window>().ok())
                    .filter(|top| {
                        top.is_visible() && top != shell.window.upcast_ref::<gtk::Window>()
                    })
                    .collect();
                let roots = if dialogs.is_empty() {
                    vec![window.clone()]
                } else {
                    opened.push(format!("{}: {wording}", pane.id));
                    dialogs.iter().map(|it| it.clone().upcast()).collect()
                };
                for root in roots {
                    let found = tree::unnamed(&root);
                    missing.extend(
                        found
                            .into_iter()
                            .map(|it| format!("{}, {wording}: {it}", pane.id)),
                    );
                }
                for dialog in dialogs {
                    dialog.destroy();
                }
            }
        }
        println!("dialogs opened: {opened:#?}");
        assert!(!opened.is_empty(), "no button opened a dialog");
        // A kept pane stays in the window, so it is found again on each later pane: each once.
        let mut seen = std::collections::HashSet::new();
        missing.retain(|it| seen.insert(it.split_once(": ").map(|(_, what)| what.to_owned())));
        assert!(missing.is_empty(), "controls with no name: {missing:#?}");
        shell.window.close();
    }

    /// The colour `widget` shows at `x`, `y`, as (red, green, blue).
    pub fn shown(widget: &impl IsA<gtk::Widget>, x: usize, y: usize) -> [u8; 3] {
        let widget = widget.upcast_ref::<gtk::Widget>();
        let (width, height) = (widget.width(), widget.height());
        let snapshot = gtk::Snapshot::new();
        gtk::WidgetPaintable::new(Some(widget)).snapshot(
            &snapshot,
            f64::from(width),
            f64::from(height),
        );
        let texture = widget
            .native()
            .and_then(|native| native.renderer())
            .expect("a renderer")
            .render_texture(
                snapshot.to_node().expect("something drawn"),
                Some(&gtk::graphene::Rect::new(
                    0.0,
                    0.0,
                    width as f32,
                    height as f32,
                )),
            );
        let stride = width as usize * 4;
        let mut data = vec![0; stride * height as usize];
        texture.download(&mut data, stride);
        // Blue, green, red, alpha.
        let at = y * stride + x * 4;
        [data[at + 2], data[at + 1], data[at]]
    }

    /// The widgets under `root`, depth first.
    fn all_under(root: &gtk::Widget) -> Vec<gtk::Widget> {
        let mut found = vec![root.clone()];
        let mut child = root.first_child();
        while let Some(widget) = child {
            found.extend(all_under(&widget));
            child = widget.next_sibling();
        }
        found
    }

    /// V30: on the real Accounts pane, "Add a person…" is not touching the card above it: it stands in the line with
    /// its own heading, and the sections keep the page's gap.
    #[test]
    #[ignore = "needs a display"]
    fn the_add_person_button_is_clear_of_the_card_above() {
        gtk::init().expect("a display");
        let users = crate::panes::build("users");
        let add = all_under(&users)
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
            .find(|button| {
                button
                    .label()
                    .is_some_and(|label| label.starts_with("Add a person"))
            })
            .expect("the Add a person button");
        let top = add.parent().expect("its line");
        assert!(
            top.first_child()
                .is_some_and(|first| first.has_css_class("section-heading")),
            "beside the section's heading, over its card"
        );
    }

    /// V2 / V16: every pane, built, asks for no more than the window leaves it, at text 1.0 and 1.3.
    /// It builds the real panes, so it needs a throwaway HOME, a private session bus and no system bus, for example
    /// `HOME=$(mktemp -d) XDG_CONFIG_HOME=$HOME/.config XDG_RUNTIME_DIR=... DBUS_SESSION_BUS_ADDRESS=<a private
    /// dbus-daemon> DBUS_SYSTEM_BUS_ADDRESS=unix:path=/nonexistent GDK_BACKEND=broadway BROADWAY_DISPLAY=:7 cargo test
    /// -p autark-settings every_pane_fits -- --ignored --nocapture`. Services are not there, so what is measured is each
    /// pane's own layout and its "unavailable" state, not a populated list.
    #[test]
    #[ignore = "needs a display, a throwaway HOME and a private bus"]
    fn every_pane_fits_the_window_at_both_text_sizes() {
        let home = std::env::var("HOME").unwrap_or_default();
        assert!(
            home.starts_with("/tmp"),
            "run in a throwaway HOME, not {home}"
        );
        gtk::init().expect("a display");
        crate::load_css();
        // The window opens at 960 (window.rs) and the sidebar is 252 of it.
        let budget = 960 - 252;
        let settings = gtk::Settings::default().expect("settings");
        let context = gtk::glib::MainContext::default();
        let mut too_wide = Vec::new();
        let mut over_half = Vec::new();
        for scale in [1.0, 1.3] {
            settings.set_gtk_xft_dpi((96.0 * scale * 1024.0) as i32);
            for pane in crate::panes::PANES {
                let page = crate::panes::build(pane.id);
                let holder = gtk::Window::new();
                holder.set_default_size(budget, 700);
                holder.set_child(Some(&page));
                holder.present();
                let until = std::time::Instant::now() + std::time::Duration::from_millis(300);
                while std::time::Instant::now() < until {
                    context.iteration(false);
                }
                // What the content asks for, under the scrolled window that holds it.
                let content = page
                    .downcast_ref::<gtk::ScrolledWindow>()
                    .and_then(|scrolled| scrolled.child())
                    .and_then(|viewport| viewport.downcast::<gtk::Viewport>().ok())
                    .and_then(|viewport| viewport.child())
                    .unwrap_or_else(|| page.clone());
                let width = content.measure(gtk::Orientation::Horizontal, -1).0;
                println!("{scale:.1}  {width:4}  {}", pane.id);
                if width > budget {
                    too_wide.push(format!("{} at {scale} wants {width}", pane.id));
                }
                if width > PANE_MIN_WIDTH {
                    over_half.push(format!("{}@{scale}={width}", pane.id));
                }
                holder.close();
            }
        }
        println!("scrolls sideways in a half-screen window (over {PANE_MIN_WIDTH}): {over_half:?}");
        assert!(too_wide.is_empty(), "wider than the window: {too_wide:?}");
    }

    /// The design's sheet: cards 620 wide, however wide the window, and no wider than a narrow one leaves.
    #[test]
    #[ignore = "needs a display"]
    fn the_cards_are_620_wide_at_most() {
        gtk::init().expect("a display");
        crate::load_css();
        for (window, cards) in [(1400, 620), (500, 420)] {
            let (scrolled, column) = page();
            let card = group();
            card.append(&row(
                "A label",
                Some("A note that is far longer than a card is wide, and then some more of it, so that it has to be wrapped onto lines"),
                &value("42"),
            ));
            column.append(&card);
            let holder = gtk::Window::new();
            holder.set_default_size(window, 400);
            holder.set_child(Some(&scrolled));
            holder.present();
            settle(400);
            // With its border.
            let wide = card.compute_bounds(&column).expect("laid out").width();
            assert_eq!(wide as i32, cards, "in a window {window} wide");
            holder.destroy();
        }
    }

    /// The design's slider row is 44 px like every other, with a track of 168.
    #[test]
    #[ignore = "needs a display"]
    fn a_slider_row_is_44_high_with_a_168_px_track() {
        gtk::init().expect("a display");
        crate::load_css();
        let (scrolled, column) = page();
        let card = group();
        let line = slider(0.0, 100.0, 1.0, 40.0, "", "", |_| {});
        let scale = line
            .first_child()
            .and_downcast::<gtk::Scale>()
            .expect("the scale");
        let row = row("A slider", None, &line);
        card.append(&row);
        column.append(&card);
        let holder = gtk::Window::new();
        // As `settings`, whose sheet the rows are drawn by.
        holder.add_css_class("settings");
        autark_common::app::adopt(&holder);
        holder.set_default_size(960 - 252, 400);
        holder.set_child(Some(&scrolled));
        holder.present();
        settle(400);
        // The only row of its card, so no hairline under it.
        let high = row.compute_bounds(&column).expect("laid out").height();
        assert_eq!((high as i32, scale.range_rect().width()), (44, 168));
        holder.destroy();
    }

    /// S49: the wheel over a slider without focus scrolls the page and leaves the value; with focus the slider takes it.
    #[test]
    #[ignore = "needs a display"]
    fn the_wheel_over_a_slider_without_focus_scrolls_the_page_and_keeps_the_value() {
        gtk::init().expect("a display");
        let (scrolled, column) = page();
        let slider = slider(0.0, 100.0, 1.0, 50.0, "Slow", "Fast", |_| {});
        let first = gtk::Button::with_label("first");
        column.append(&first);
        column.append(&slider);
        let filler = gtk::Box::new(gtk::Orientation::Vertical, 0);
        filler.set_size_request(10, 3000);
        column.append(&filler);
        let holder = gtk::Window::new();
        holder.set_default_size(700, 400);
        holder.set_child(Some(&scrolled));
        holder.present();
        // Until the compositor has given the window its size.
        settle(300);
        let scale = slider
            .first_child()
            .and_then(|first| first.next_sibling())
            .and_downcast::<gtk::Scale>()
            .expect("the scale");
        // Sends the wheel (a click is 1.0) or a touchpad's fraction to the slider's own controller; whether it took it.
        let wheel = |amount: f64| {
            let controllers = scale.observe_controllers();
            (0..controllers.n_items())
                .filter_map(|index| {
                    controllers
                        .item(index)
                        .and_downcast::<gtk::EventControllerScroll>()
                })
                .find(|controller| controller.propagation_phase() == gtk::PropagationPhase::Capture)
                .expect("the wheel guard")
                .emit_by_name::<bool>("scroll", &[&0.0f64, &amount])
        };
        first.grab_focus();
        assert!(!scale.is_focus());
        let page = scrolled.vadjustment();
        let before = page.value();
        assert!(wheel(1.0), "the click is taken by the guard");
        assert_eq!(scale.value(), 50.0, "the slider kept its value");
        assert!(page.value() > before, "the page moved");
        let before = page.value();
        assert!(wheel(0.25), "a touchpad's fraction too");
        assert!(page.value() > before, "the page moved by a fraction");

        scale.grab_focus();
        assert!(scale.is_focus(), "the slider has the focus");
        let before = page.value();
        assert!(!wheel(1.0), "a focused slider is left to take the wheel");
        assert_eq!(page.value(), before, "and the page stays");
        holder.close();
    }

    #[test]
    #[ignore = "needs a Wayland display"]
    fn a_switch_whose_change_failed_goes_back_and_the_error_shows_at_the_top() {
        gtk::init().expect("a display");
        let context = gtk::glib::MainContext::default();
        let calls = Rc::new(RefCell::new(Vec::new()));
        let switch = switch(false, {
            let calls = calls.clone();
            move |on| {
                calls.borrow_mut().push(on);
                kept(Err("power.toml isn't valid TOML".into()), |_| {})
            }
        });
        switch.set_active(true);
        while context.iteration(false) {}
        assert!(!switch.is_active(), "it went back");
        assert!(!switch.state());
        // Going back saved nothing.
        assert_eq!(*calls.borrow(), [true]);

        // One that saves stays.
        let fine = super::switch(false, |_| kept(Ok(()), |_| {}));
        fine.set_active(true);
        while context.iteration(false) {}
        assert!(fine.is_active());

        let (_page, column) = page();
        column.append(&title("Power", None));
        column.append(&note("a row"));
        let status = note("");
        column.append(&status);
        status_at_top(&column, &status);
        let second = column.first_child().and_then(|first| first.next_sibling());
        assert_eq!(second.as_ref(), Some(status.upcast_ref::<gtk::Widget>()));
    }
}
