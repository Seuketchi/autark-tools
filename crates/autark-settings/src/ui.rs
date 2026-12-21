//! The pieces every pane is made of, as the design draws them: a title, sections with a heading and an aside,
//! rounded groups of rows, and the controls that sit at a row's end.

use std::cell::{Cell, OnceCell};
use std::rc::Rc;

use gtk::prelude::*;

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
        label.set_wrap(true);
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
    row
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
        label.set_wrap(true);
        text.append(&label);
    }
    text
}

pub fn note(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class("note");
    label.set_xalign(0.0);
    label
}

/// A value shown at a row's end, right-aligned and selectable.
pub fn value(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class("value");
    label.set_xalign(1.0);
    label.set_selectable(true);
    label.set_wrap(true);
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
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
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
        line.append(&note(left));
    }
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, min, max, step);
    scale.set_value(value);
    scale.set_width_request(220);
    scale.set_draw_value(false);
    scale.connect_value_changed(move |scale| changed(scale.value()));
    line.append(&scale);
    if !right.is_empty() {
        line.append(&note(right));
    }
    line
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

/// The pane's content in a scrolled column, as every pane is laid out.
pub fn page() -> (gtk::ScrolledWindow, gtk::Box) {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 18);
    column.add_css_class("page");
    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&column)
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
type Waiting = Option<(gtk::glib::SourceId, Box<dyn FnOnce()>)>;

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
            pending.remove();
        }
        let slot = self.0.clone();
        let id = gtk::glib::timeout_add_local_once(delay, move || {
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
        let id = gtk::glib::timeout_add_local_once(delay, move || {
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
            id.remove();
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
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    /// The tests that run the default main context, one at a time: it has one owner.
    static MAIN: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Calls every 50 ms for 1.2 s: the debounce never runs, the throttle runs at least twice.
    #[test]
    fn a_throttle_keeps_running_while_calls_keep_coming_where_a_debounce_would_wait_forever() {
        use std::time::{Duration, Instant};
        let _one = MAIN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let context = gtk::glib::MainContext::default();
        let _owned = context.acquire().expect("the default main context");
        {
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
        }
    }

    #[test]
    fn closing_puts_a_waiting_save_through_once() {
        let _one = MAIN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let context = gtk::glib::MainContext::default();
        let _owner = context.acquire().expect("the main context");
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
