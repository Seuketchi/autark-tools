//! The app list: the apps under one heading and the Background row under a rule, a row each and, under an open one, its
//! processes. Also what the Ports page shares with it: the list's frame, the headings, the tiles and words in its place.

use std::cell::RefCell;
use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::rc::Rc;
use std::time::Duration;

use autark_common::stats::Snapshot;
use autark_common::theme;
use gtk::prelude::*;
use gtk::{gdk, glib, pango};

use crate::sidebar::{Sign, sign};
use crate::stats::model::{self, Column, Group, Order, Page, Pick, Row, rate};
use crate::window::{ListCallbacks, View, app_icon, patch};

/// How long an app asked to quit, or to free its port, may take before the list says it is still there.
pub const PATIENCE: Duration = Duration::from_secs(8);

pub struct Table {
    list: List,
    calls: ListCallbacks,
    places: RefCell<Places>,
    shown: Rc<RefCell<Shown>>,
}

/// A list's frame: its headings over its rows, which scroll.
pub struct List {
    pub root: gtk::Box,
    pub headings: gtk::Box,
    pub rows: gtk::Box,
}

/// The rows' places: worked out once a reading, and kept for the looks between.
#[derive(Default)]
struct Places {
    order: Order,
    /// The reading and the sorting `picks` is in.
    of: Option<(u64, Column, bool)>,
    picks: Vec<Pick>,
}

/// What the keys go through: the rows as they stand, and the picked one.
#[derive(Default)]
struct Shown {
    lines: Vec<Line>,
    pick: Option<Pick>,
}

struct Line {
    pick: Pick,
    /// Whether it is open, for a row with processes under it.
    open: Option<bool>,
    /// The row a process's row is under.
    parent: Option<Pick>,
    /// The row's name for a screen reader.
    said: String,
}

/// What a key asks of the list.
#[derive(Debug, PartialEq)]
enum Act {
    Pick(Pick),
    /// Opens or closes its processes.
    Toggle(Pick),
    Details(Pick),
    Menu(Pick),
}

/// A sign the list draws, on a 24 grid.
#[derive(Clone, Copy, Debug)]
pub enum Glyph {
    Down,
    Up,
    Next,
    /// The Background row.
    Layers,
    Container,
    /// Held by the system or another user.
    System,
    Network,
}

impl Table {
    pub fn new(calls: ListCallbacks) -> Self {
        let list = List::new(&calls.on_hold);
        list.rows
            .set_property("accessible-role", gtk::AccessibleRole::List);
        let shown = Rc::new(RefCell::new(Shown::default()));
        keyboard(&list.rows, shown.clone(), calls.clone());
        Self {
            list,
            calls,
            places: RefCell::default(),
            shown,
        }
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.list.root
    }

    #[cfg(test)]
    pub fn rows(&self) -> &gtk::Box {
        &self.list.rows
    }

    #[cfg(test)]
    pub fn columns(&self) -> &gtk::Box {
        &self.list.headings
    }

    /// Shows the latest.
    pub fn update(&self, view: &View) {
        let Some(snapshot) = view.snapshot else {
            return;
        };
        let headings = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let lines = if view.page == Page::Network {
            self.network(view, snapshot, &headings, &rows);
            Vec::new()
        } else {
            self.apps(view, snapshot, &headings, &rows)
        };
        self.list.show(headings, rows);
        self.say(&lines, view.pick);
        let pick = view.pick.cloned();
        self.shown.replace(Shown { lines, pick });
    }

    /// Tells a screen reader each row's name and which is picked. After the rows are shown: a row kept from the look
    /// before is the same widget, and would go on saying what it was made with.
    fn say(&self, lines: &[Line], pick: Option<&Pick>) {
        let rows = std::iter::successors(self.list.rows.first_child(), |row| row.next_sibling())
            .filter(|row| row.has_css_class("row"));
        for (row, line) in rows.zip(lines) {
            row.update_property(&[gtk::accessible::Property::Label(&line.said)]);
            let picked = pick == Some(&line.pick);
            row.update_state(&[gtk::accessible::State::Selected(Some(picked))]);
        }
    }

    /// The apps under their heading and the Background row, sorted, and what a search leaves of them.
    fn apps(
        &self,
        view: &View,
        snapshot: &Snapshot,
        headings: &gtk::Box,
        out: &gtk::Box,
    ) -> Vec<Line> {
        let sorted = self.places.borrow_mut().arrange(
            model::rows(snapshot),
            snapshot.time,
            view.sort,
            view.hold,
        );
        let query = view.query.to_lowercase();
        let (apps, background): (Vec<&Row>, Vec<&Row>) = sorted
            .iter()
            .filter(|row| found(row, &query))
            .partition(|row| row.group == Group::Apps);
        if !query.is_empty() && apps.is_empty() && background.is_empty() {
            let title = format!("No apps match “{}”", view.query);
            out.append(&message(&title, Some(&self.calls.on_clear_search)));
            return Vec::new();
        }
        let columns = view.page.columns_for(snapshot);
        let width = width(columns.len(), view.narrow);
        self.headings(view, snapshot, width, headings);
        let mut lines = Vec::new();
        if !apps.is_empty() || query.is_empty() {
            out.append(&words("Apps", "group"));
        }
        if apps.is_empty() && query.is_empty() {
            out.append(&words("No apps are open", "no-apps"));
        }
        for row in apps {
            self.append(view, snapshot, row, width, out, &mut lines);
        }
        let above = !lines.is_empty();
        for row in background {
            // The line parts Background from the apps; with none of those it would stand at the top.
            if above {
                out.append(&rule());
            }
            self.append(view, snapshot, row, width, out, &mut lines);
        }
        lines
    }

    fn headings(&self, view: &View, snapshot: &Snapshot, width: i32, out: &gtk::Box) {
        let (sorted, descending) = view.sort;
        let arrow = if descending { Glyph::Down } else { Glyph::Up };
        let of = |column: Column| {
            let arrow = (column == sorted).then_some(arrow);
            heading(column, arrow, &self.calls.on_sort)
        };
        let name = of(Column::Name);
        name.set_hexpand(true);
        if let Some(words) = name.child() {
            words.set_halign(gtk::Align::Start);
        }
        out.append(&name);
        for &column in view.page.columns_for(snapshot) {
            let button = of(column);
            button.set_width_request(width);
            button.set_tooltip_text(tip(column, snapshot).as_deref());
            out.append(&button);
        }
    }

    /// The Network page: the whole laptop's two rates, and why there is no more.
    fn network(&self, view: &View, snapshot: &Snapshot, headings: &gtk::Box, out: &gtk::Box) {
        let columns = view.page.columns();
        let width = width(columns.len(), view.narrow);
        let name = plain_heading("Network");
        name.set_hexpand(true);
        headings.append(&name);
        let (sorted, descending) = view.sort;
        let arrow = if descending { Glyph::Down } else { Glyph::Up };
        for &column in columns {
            let arrow = (column == sorted).then_some(arrow);
            let button = heading(column, arrow, &self.calls.on_sort);
            button.set_width_request(width);
            headings.append(&button);
        }
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        row.add_css_class("row");
        row.add_css_class("whole");
        row.set_widget_name("network");
        row.append(&identity(&tile(Glyph::Network), "All networks"));
        for bytes in [snapshot.network.read, snapshot.network.write] {
            row.append(&number(&rate(bytes as f64), width));
        }
        out.append(&row);
        let note = "Activity can't show network use by app yet.";
        out.append(&words(note, "network-note"));
    }

    /// An app's row, or the Background row, and under an open one its processes.
    fn append(
        &self,
        view: &View,
        snapshot: &Snapshot,
        app: &Row,
        width: i32,
        out: &gtk::Box,
        lines: &mut Vec<Line>,
    ) {
        let columns = view.page.columns_for(snapshot);
        let open = view.expanded.contains(&app.pick) && !app.children.is_empty();
        let row = self.row(view, &app.pick);

        let chevron = gtk::Button::builder()
            .child(&glyph(if open { Glyph::Down } else { Glyph::Next }))
            .focusable(false)
            .sensitive(!app.children.is_empty())
            .build();
        // Another name opened than closed: its words for a screen reader are set as it is made.
        chevron.set_widget_name(if open {
            "chevron:open"
        } else {
            "chevron:closed"
        });
        chevron.add_css_class("chevron");
        chevron.add_css_class("flat");
        let label = if open {
            "Hide processes"
        } else {
            "Show processes"
        };
        chevron.update_property(&[gtk::accessible::Property::Label(label)]);
        let (expand, pick) = (self.calls.on_expand.clone(), app.pick.clone());
        chevron.connect_clicked(move |_| expand(pick.clone()));
        row.append(&chevron);

        let picture = match &app.pick {
            Pick::App(id) => (snapshot.apps.iter())
                .find(|found| found.id == *id)
                .map(|found| app_icon(found, 20)),
            _ => None,
        };
        let name = identity(
            &picture.unwrap_or_else(|| tile(Glyph::Layers).upcast()),
            &app.name,
        );
        let mut said = app.name.clone();
        if let Pick::App(id) = &app.pick
            && let Some(chip) = chip(view, id)
        {
            name.append(&words(&chip, "row-flag"));
            said = format!("{said}, {chip}");
        }
        row.append(&name);
        cells(&row, app, columns, width, &app.name);
        out.append(&row);
        lines.push(Line {
            pick: app.pick.clone(),
            open: (!app.children.is_empty()).then_some(open),
            parent: None,
            said,
        });
        if !open {
            return;
        }
        for process in &app.children {
            let row = self.row(view, &process.pick);
            row.add_css_class("process");
            let name = name_label(&process.name);
            name.set_hexpand(true);
            row.append(&name);
            cells(&row, process, columns, width, &app.name);
            out.append(&row);
            lines.push(Line {
                pick: process.pick.clone(),
                open: None,
                parent: Some(app.pick.clone()),
                said: process.name.clone(),
            });
        }
    }

    /// An empty row for `pick`, marked when it is the picked one, that answers clicks and takes the keyboard.
    fn row(&self, view: &View, pick: &Pick) -> gtk::Box {
        let row = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .accessible_role(gtk::AccessibleRole::ListItem)
            .build();
        row.add_css_class("row");
        row.set_widget_name(&row_name(pick));
        row.set_focusable(true);
        if view.pick == Some(pick) {
            row.add_css_class("selected");
        }
        clicks(&row, pick.clone(), &self.calls);
        row
    }
}

impl List {
    /// `on_hold` hears when the pointer comes onto the rows and leaves them.
    pub fn new(on_hold: &Rc<dyn Fn(bool)>) -> Self {
        let headings = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        headings.add_css_class("columns");
        let rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
        rows.add_css_class("rows");
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&rows)
            .build();
        let pointer = gtk::EventControllerMotion::new();
        let hold = on_hold.clone();
        pointer.connect_enter(move |_, _, _| hold(true));
        let hold = on_hold.clone();
        pointer.connect_leave(move |_| hold(false));
        scroller.add_controller(pointer);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("table");
        root.set_vexpand(true);
        root.append(&headings);
        root.append(&scroller);
        Self {
            root,
            headings,
            rows,
        }
    }

    /// Puts what was just built onto the list's own widgets, where what is still there is kept and only its words
    /// change: a click or the keyboard focus on a row outlives the update. With no headings the line of them goes.
    pub fn show(&self, headings: gtk::Box, rows: gtk::Box) {
        self.headings.set_visible(headings.first_child().is_some());
        patch(&self.rows, &rows);
        patch(&self.headings, &headings);
    }
}

impl Places {
    /// `rows` in the list's order. It changes with a new reading or a new sorting, and not with another look at the
    /// same ones; `hold` (the pointer is on the list) keeps the places from one reading to the next.
    fn arrange(
        &mut self,
        mut rows: Vec<Row>,
        time: u64,
        (column, descending): (Column, bool),
        hold: bool,
    ) -> Vec<Row> {
        let of = Some((time, column, descending));
        if self.of == of {
            rows.sort_by_key(|row| {
                (self.picks.iter())
                    .position(|pick| *pick == row.pick)
                    .unwrap_or(usize::MAX)
            });
            return rows;
        }
        self.of = of;
        let rows = self.order.arrange(rows, column, descending, hold);
        self.picks = rows.iter().map(|row| row.pick.clone()).collect();
        rows
    }
}

/// A number column's width: four stand wide, five closer, and all of them closer in a narrow window.
fn width(columns: usize, narrow: bool) -> i32 {
    match (columns >= 5, narrow) {
        (false, false) => 160,
        (false, true) => 128,
        (true, false) => 132,
        (true, true) => 108,
    }
}

/// Whether a search, in lower case, shows the row: by its name or one of its processes'.
fn found(row: &Row, query: &str) -> bool {
    std::iter::once(row)
        .chain(&row.children)
        .any(|row| row.name.to_lowercase().contains(query))
}

/// What stands beside an app's name: how it takes being asked to quit, else how long it has been busy.
fn chip(view: &View, id: &str) -> Option<String> {
    match view.quitting.and_then(|asked| asked.get(id)) {
        Some(asked) if asked.elapsed() < PATIENCE => Some("Closing…".to_owned()),
        Some(_) => Some("Still open".to_owned()),
        None => view.history.flag(id),
    }
}

/// What `key` does with the keyboard at `at`. Up and Down pick, Left and Right close and open, Enter opens Details, and
/// the Menu key or Shift+F10 the row's menu.
fn pressed(
    lines: &[Line],
    at: Option<&Pick>,
    key: gdk::Key,
    held: gdk::ModifierType,
) -> Option<Act> {
    if held.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK) {
        return None;
    }
    let place = at.and_then(|at| lines.iter().position(|line| line.pick == *at));
    let line = place.map(|place| &lines[place]);
    let to = |place: usize| lines.get(place).map(|line| Act::Pick(line.pick.clone()));
    let here = |act: fn(Pick) -> Act| line.map(|line| act(line.pick.clone()));
    match key {
        gdk::Key::Up | gdk::Key::KP_Up => to(place.map_or(0, |place| place.saturating_sub(1))),
        gdk::Key::Down | gdk::Key::KP_Down => {
            to(place.map_or(0, |place| (place + 1).min(lines.len() - 1)))
        }
        gdk::Key::Left | gdk::Key::KP_Left => match line?.open {
            Some(true) => here(Act::Toggle),
            _ => line?.parent.clone().map(Act::Pick),
        },
        gdk::Key::Right | gdk::Key::KP_Right if line?.open == Some(false) => here(Act::Toggle),
        gdk::Key::Return | gdk::Key::KP_Enter => here(Act::Details),
        gdk::Key::Menu => here(Act::Menu),
        gdk::Key::F10 if held.contains(gdk::ModifierType::SHIFT_MASK) => here(Act::Menu),
        _ => None,
    }
}

/// The keys of the list, on whatever row has the focus, or else on the picked one.
fn keyboard(rows: &gtk::Box, shown: Rc<RefCell<Shown>>, calls: ListCallbacks) {
    let keys = gtk::EventControllerKey::new();
    let weak = rows.downgrade();
    keys.connect_key_pressed(move |_, key, _, held| {
        let Some(rows) = weak.upgrade() else {
            return glib::Propagation::Proceed;
        };
        let focused = rows.focus_child().map(|row| row.widget_name());
        let act = {
            let shown = shown.borrow();
            let at = (shown.lines.iter())
                .find(|line| focused.as_deref() == Some(row_name(&line.pick).as_str()))
                .map(|line| &line.pick)
                .or(shown.pick.as_ref());
            pressed(&shown.lines, at, key, held)
        };
        // The borrow is over: what is asked for shows the list again.
        match act {
            Some(Act::Pick(pick)) => {
                (calls.on_pick)(pick.clone());
                if let Some(row) = row_of(&rows, &pick) {
                    row.grab_focus();
                }
            }
            Some(Act::Toggle(pick)) => (calls.on_expand)(pick),
            Some(Act::Details(pick)) => (calls.on_activate)(pick),
            Some(Act::Menu(pick)) => {
                if let Some(row) = row_of(&rows, &pick) {
                    // Under the name, as if it had been clicked there.
                    (calls.on_context)(pick, &row, 36.0, f64::from(row.height()));
                }
            }
            None => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    });
    rows.add_controller(keys);
}

/// A row's widget name, which has to say what its click and its buttons act on.
fn row_name(pick: &Pick) -> String {
    match pick {
        Pick::App(app) => format!("app:{app}"),
        Pick::Process { app, pid, start } => format!("process:{app}:{pid}:{start}"),
        Pick::Background => "background".to_owned(),
    }
}

fn row_of(rows: &gtk::Box, pick: &Pick) -> Option<gtk::Widget> {
    let name = row_name(pick);
    let mut child = rows.first_child();
    while let Some(row) = child {
        if row.widget_name() == name {
            return Some(row);
        }
        child = row.next_sibling();
    }
    None
}

/// Picks on a click, opens Details on a double click, and asks for the menu on a right click. The handlers live as long
/// as the row, so the row's name has to say what `pick` is.
fn clicks(row: &gtk::Box, pick: Pick, calls: &ListCallbacks) {
    let click = gtk::GestureClick::new();
    let (on_pick, on_activate) = (calls.on_pick.clone(), calls.on_activate.clone());
    let picked = pick.clone();
    click.connect_released(move |gesture, presses, _, _| {
        // The keys go on from the row that was clicked.
        if let Some(row) = gesture.widget() {
            row.grab_focus();
        }
        if presses == 2 {
            on_activate(picked.clone());
        } else {
            on_pick(picked.clone());
        }
    });
    row.add_controller(click);
    let menu = gtk::GestureClick::new();
    menu.set_button(gdk::BUTTON_SECONDARY);
    let on_context = calls.on_context.clone();
    menu.connect_pressed(move |gesture, _, x, y| {
        if let Some(row) = gesture.widget() {
            on_context(pick.clone(), &row, x, y);
        }
    });
    row.add_controller(menu);
}

/// A heading that sorts by its column on a click, the sorted one with `arrow` left of its word.
pub fn heading(column: Column, arrow: Option<Glyph>, on_sort: &Rc<dyn Fn(Column)>) -> gtk::Button {
    let words = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    words.set_halign(gtk::Align::End);
    if let Some(arrow) = arrow {
        words.append(&glyph(arrow));
    }
    words.append(&gtk::Label::new(Some(column.title())));
    let button = gtk::Button::builder().child(&words).build();
    button.set_widget_name(&format!("sort:{column:?}"));
    button.add_css_class("heading");
    button.add_css_class("flat");
    if arrow.is_some() {
        button.add_css_class("sorted");
    }
    let name = format!("Sort by {}", column.title());
    button.update_property(&[gtk::accessible::Property::Label(&name)]);
    let on_sort = on_sort.clone();
    button.connect_clicked(move |_| on_sort(column));
    button
}

/// A heading that only names its column.
pub fn plain_heading(text: &str) -> gtk::Label {
    words(text, "heading")
}

/// What pointing at a heading says, where the word alone doesn't.
fn tip(column: Column, snapshot: &Snapshot) -> Option<String> {
    match column {
        Column::Processor => Some(format!("Share of all {} cores", snapshot.cpu.cores.len())),
        Column::Card => Some("Share of the graphics card".to_owned()),
        Column::Impact if snapshot.power.is_some() => {
            Some("Share of the power being used".to_owned())
        }
        Column::Impact => Some("Estimated from processor use".to_owned()),
        _ => None,
    }
}

/// A line of words from the left, of this CSS class.
pub fn words(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::builder().label(text).xalign(0.0).build();
    label.add_css_class(class);
    label
}

pub fn name_label(name: &str) -> gtk::Label {
    let label = words(name, "name");
    label.set_ellipsize(pango::EllipsizeMode::End);
    label
}

/// A row's picture and name, which take the room the columns leave.
pub fn identity(picture: &impl IsA<gtk::Widget>, name: &str) -> gtk::Box {
    let identity = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    identity.add_css_class("identity");
    identity.set_hexpand(true);
    identity.append(picture);
    identity.append(&name_label(name));
    identity
}

/// A figure, against the right edge of its column.
pub fn number(text: &str, width: i32) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .xalign(1.0)
        .width_request(width)
        .build();
    label.add_css_class("number");
    label
}

/// A row's figures, with what pointing at one says where it needs saying; `app` is whose row it is.
fn cells(out: &gtk::Box, row: &Row, columns: &[Column], width: i32, app: &str) {
    for &column in columns {
        let text = row.cell(column);
        let cell = number(&text, width);
        if text == "—" {
            cell.set_tooltip_text(Some("Not available for this app"));
        } else if column == Column::Card && text == "Idle" {
            cell.add_css_class("idle");
            let tip = format!("{app} has the graphics card open but isn't using it");
            cell.set_tooltip_text(Some(&tip));
        }
        out.append(&cell);
    }
}

/// The thin line over the Background row.
pub fn rule() -> gtk::Box {
    let rule = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    rule.add_css_class("rule");
    rule.set_widget_name("rule");
    rule
}

/// Words in the list's place, in its middle, with the way out of a search when there was one.
pub fn message(title: &str, clear: Option<&Rc<dyn Fn()>>) -> gtk::Box {
    let message = gtk::Box::new(gtk::Orientation::Vertical, 8);
    message.add_css_class("no-match");
    message.set_widget_name("message");
    message.set_vexpand(true);
    message.set_valign(gtk::Align::Center);
    let label = gtk::Label::builder().label(title).wrap(true).build();
    message.append(&label);
    if let Some(clear) = clear {
        let button = gtk::Button::with_label("Clear search");
        button.set_halign(gtk::Align::Center);
        let clear = clear.clone();
        button.connect_clicked(move |_| clear());
        message.append(&button);
    }
    message
}

/// A 20 px tile with a sign, for what has no picture of its own.
pub fn tile(sign: Glyph) -> gtk::Box {
    let tile = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    tile.add_css_class("sign-tile");
    tile.set_widget_name(&format!("tile:{sign:?}"));
    tile.set_size_request(20, 20);
    tile.set_valign(gtk::Align::Center);
    // The sign stands in the middle; the tile itself takes no more room than its own.
    tile.set_hexpand(false);
    let mark = glyph(sign);
    mark.set_hexpand(true);
    tile.append(&mark);
    tile
}

/// A sign, 16 px, in the colour of the words around it.
pub fn glyph(glyph: Glyph) -> gtk::DrawingArea {
    let area = if let Glyph::Network = glyph {
        sign(Sign::Page(Page::Network))
    } else {
        let area = gtk::DrawingArea::builder()
            .content_width(16)
            .content_height(16)
            .valign(gtk::Align::Center)
            .halign(gtk::Align::Center)
            .build();
        theme::redraw_on_change(&area);
        area.set_draw_func(move |area, cr, width, _| {
            let ink = area.color();
            cr.set_source_rgba(
                ink.red().into(),
                ink.green().into(),
                ink.blue().into(),
                ink.alpha().into(),
            );
            draw(glyph, cr, f64::from(width) / 24.0);
        });
        area
    };
    // What it draws can't be read back; the name tells a refresh that it is the same.
    area.set_widget_name(&format!("sign:{glyph:?}"));
    area
}

fn draw(glyph: Glyph, cr: &gtk::cairo::Context, scale: f64) {
    cr.set_line_width(1.4);
    cr.set_line_cap(gtk::cairo::LineCap::Round);
    cr.set_line_join(gtk::cairo::LineJoin::Round);
    let path = |points: &[(f64, f64)]| {
        cr.new_sub_path();
        for &(x, y) in points {
            cr.line_to(x * scale, y * scale);
        }
    };
    match glyph {
        Glyph::Down => path(&[(5.5, 9.5), (12.0, 16.0), (18.5, 9.5)]),
        Glyph::Up => path(&[(5.5, 14.5), (12.0, 8.0), (18.5, 14.5)]),
        Glyph::Next => path(&[(9.5, 5.5), (16.0, 12.0), (9.5, 18.5)]),
        Glyph::Layers => {
            path(&[(12.0, 4.0), (21.0, 9.0), (12.0, 14.0), (3.0, 9.0)]);
            cr.close_path();
            path(&[(3.0, 13.5), (12.0, 18.5), (21.0, 13.5)]);
        }
        Glyph::Container => {
            path(&[
                (12.0, 3.0),
                (20.0, 7.5),
                (20.0, 16.5),
                (12.0, 21.0),
                (4.0, 16.5),
                (4.0, 7.5),
            ]);
            cr.close_path();
            path(&[(4.0, 7.5), (12.0, 12.0), (20.0, 7.5)]);
            path(&[(12.0, 12.0), (12.0, 21.0)]);
        }
        Glyph::System => {
            // A gear of eight square teeth, and its hub.
            let teeth: Vec<(f64, f64)> = (0..8)
                .flat_map(|tooth| {
                    let middle = f64::from(tooth) / 8.0 * TAU - FRAC_PI_2;
                    let half = PI / 8.0;
                    [(-0.62, 7.2), (-0.42, 9.6), (0.42, 9.6), (0.62, 7.2)].map(|(turn, radius)| {
                        let angle = middle + turn * half;
                        (12.0 + radius * angle.cos(), 12.0 + radius * angle.sin())
                    })
                })
                .collect();
            path(&teeth);
            cr.close_path();
            cr.new_sub_path();
            cr.arc(12.0 * scale, 12.0 * scale, 3.0 * scale, 0.0, TAU);
        }
        // The sidebar's own.
        Glyph::Network => {}
    }
    let _ = cr.stroke();
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::time::Instant;

    use autark_common::stats::{App, Card, CardUse, Cpu, Process, Rate};

    use super::*;
    use crate::stats::Event;
    use crate::window::State;

    fn scope(name: &str) -> String {
        format!(
            "user.slice/user-1000.slice/user@1000.service/app.slice/app-autark-{name}-0a1b2c3d.scope"
        )
    }

    /// Two launched apps with one process each, on one core, and a service for the Background row.
    fn reading(time: u64, kiln: f64, lantern: f64) -> Snapshot {
        let app = |id: String, name: &str, pid: u32, cpu: f64| App {
            cgroups: vec![id.clone()],
            id,
            name: name.into(),
            cpu,
            memory: 2_000_000_000,
            processes: vec![Process {
                pid,
                name: format!("{}-worker", name.to_lowercase()),
                cpu,
                ..Process::default()
            }],
            ..App::default()
        };
        Snapshot {
            time,
            cpu: Cpu {
                total: kiln + lantern,
                cores: vec![0.0],
                temperature: None,
            },
            network: Rate {
                read: 1_200_000,
                write: 0,
            },
            apps: vec![
                app(scope("kiln"), "Kiln", 9_000_001, kiln),
                app(scope("lantern"), "Lantern", 9_000_002, lantern),
                app(
                    "system.slice/sshd.service".to_owned(),
                    "sshd",
                    9_000_003,
                    1.0,
                ),
            ],
            ..Snapshot::default()
        }
    }

    fn heard(state: &mut State, snapshot: Snapshot) {
        state.receive(Event::Snapshot(Box::new(snapshot)));
    }

    fn kiln() -> Pick {
        Pick::App(scope("kiln"))
    }

    #[test]
    fn the_order_holds_under_the_pointer_and_from_one_look_to_the_next() {
        let mut places = Places::default();
        let by_processor = (Column::Processor, true);
        let mut arrange = |time, kiln, lantern, sort, hold| {
            let rows = model::rows(&reading(time, kiln, lantern));
            let names = places.arrange(rows, time, sort, hold);
            names.into_iter().map(|row| row.name).collect::<Vec<_>>()
        };
        let as_first = ["Kiln", "Lantern", "Background"];
        let turned = ["Lantern", "Kiln", "Background"];
        assert_eq!(arrange(1, 10.0, 5.0, by_processor, false), as_first);
        assert_eq!(arrange(2, 1.0, 90.0, by_processor, true), as_first);
        // The pointer gone and nothing new read: nothing moves till the next reading.
        assert_eq!(arrange(2, 1.0, 90.0, by_processor, false), as_first);
        assert_eq!(arrange(3, 1.0, 90.0, by_processor, false), turned);
        // A clicked heading sorts at once, pointer or not.
        assert_eq!(arrange(3, 1.0, 90.0, (Column::Name, false), true), as_first);
    }

    #[test]
    fn columns_stand_closer_when_there_are_five_and_when_the_window_is_narrow() {
        assert_eq!(
            [2, 4, 5].map(|columns| width(columns, false)),
            [160, 160, 132]
        );
        assert_eq!(
            [2, 4, 5].map(|columns| width(columns, true)),
            [128, 128, 108]
        );
    }

    #[test]
    fn a_search_shows_a_row_by_its_name_or_a_processs() {
        let rows = model::rows(&reading(1, 10.0, 5.0));
        let shown = |query: &str| {
            let found = rows.iter().filter(|row| found(row, query));
            found.map(|row| row.name.as_str()).collect::<Vec<_>>()
        };
        assert_eq!(shown(""), ["Kiln", "Lantern", "Background"]);
        assert_eq!(shown("lant"), ["Lantern"]);
        assert_eq!(shown("kiln-worker"), ["Kiln"]);
        assert_eq!(shown("sshd"), ["Background"]);
        assert_eq!(shown("kilm"), Vec::<&str>::new());
    }

    #[test]
    fn an_app_says_it_is_busy_then_closing_and_after_eight_seconds_still_open() {
        let mut state = State::default();
        // Two minutes of one busy reading after another.
        for reading_number in 0..=24 {
            heard(&mut state, reading(reading_number * 5_000, 90.0, 5.0));
        }
        let id = scope("kiln");
        assert_eq!(
            chip(&View::of(&state), &id).as_deref(),
            Some("Busy for 2 min")
        );
        let now = Instant::now();
        let long_ago = now
            .checked_sub(PATIENCE)
            .expect("a clock that has run that long");
        for (asked, said) in [(now, "Closing…"), (long_ago, "Still open")] {
            let quitting = HashMap::from([(id.clone(), asked)]);
            let view = View {
                quitting: Some(&quitting),
                ..View::of(&state)
            };
            assert_eq!(chip(&view, &id).as_deref(), Some(said));
            assert_eq!(chip(&view, &scope("lantern")), None);
        }
    }

    #[test]
    fn the_keys_pick_open_close_and_ask() {
        let process = Pick::Process {
            app: scope("kiln"),
            pid: 9_000_001,
            start: 0,
        };
        let lantern = Pick::App(scope("lantern"));
        let line = |pick: &Pick, open, parent| Line {
            pick: pick.clone(),
            open,
            parent,
            said: String::new(),
        };
        let lines = [
            line(&kiln(), Some(true), None),
            line(&process, None, Some(kiln())),
            line(&lantern, Some(false), None),
        ];
        let none = gdk::ModifierType::empty();
        let key = |at: Option<&Pick>, key| pressed(&lines, at, key, none);
        use gdk::Key;
        assert_eq!(key(None, Key::Down), Some(Act::Pick(kiln())));
        assert_eq!(
            key(Some(&kiln()), Key::Down),
            Some(Act::Pick(process.clone()))
        );
        assert_eq!(
            key(Some(&lantern), Key::Down),
            Some(Act::Pick(lantern.clone()))
        );
        assert_eq!(key(Some(&process), Key::Up), Some(Act::Pick(kiln())));
        assert_eq!(key(Some(&kiln()), Key::Up), Some(Act::Pick(kiln())));
        assert_eq!(key(Some(&kiln()), Key::Left), Some(Act::Toggle(kiln())));
        assert_eq!(key(Some(&kiln()), Key::Right), None);
        // From a process, Left goes back to its app.
        assert_eq!(key(Some(&process), Key::Left), Some(Act::Pick(kiln())));
        assert_eq!(key(Some(&process), Key::Right), None);
        assert_eq!(
            key(Some(&lantern), Key::Right),
            Some(Act::Toggle(lantern.clone()))
        );
        assert_eq!(key(Some(&lantern), Key::Left), None);
        assert_eq!(
            key(Some(&lantern), Key::Return),
            Some(Act::Details(lantern.clone()))
        );
        assert_eq!(
            key(Some(&lantern), Key::Menu),
            Some(Act::Menu(lantern.clone()))
        );
        assert_eq!(key(None, Key::Return), None);
        assert_eq!(key(Some(&lantern), Key::F10), None);
        let shift = gdk::ModifierType::SHIFT_MASK;
        assert_eq!(
            pressed(&lines, Some(&lantern), Key::F10, shift),
            Some(Act::Menu(lantern.clone()))
        );
        // Alt and Ctrl are the window's.
        let alt = gdk::ModifierType::ALT_MASK;
        assert_eq!(pressed(&lines, Some(&lantern), Key::Down, alt), None);
        assert_eq!(pressed(&[], None, Key::Down, none), None);
    }

    /// What the list told the window.
    type Told = Rc<RefCell<Vec<String>>>;

    fn calls(told: &Told) -> ListCallbacks {
        let tell = |told: &Told| {
            let told = told.clone();
            move |what: String| told.borrow_mut().push(what)
        };
        let (pick, activate, context) = (tell(told), tell(told), tell(told));
        let (sort, expand, clear) = (tell(told), tell(told), tell(told));
        ListCallbacks {
            on_pick: Rc::new(move |of| pick(format!("pick {}", row_name(&of)))),
            on_activate: Rc::new(move |of| activate(format!("details {}", row_name(&of)))),
            on_context: Rc::new(move |of: Pick, _: &gtk::Widget, _, _| {
                context(format!("menu {}", row_name(&of)));
            }),
            on_hold: Rc::new(|_| {}),
            on_sort: Rc::new(move |column| sort(format!("sort {column:?}"))),
            on_expand: Rc::new(move |of| expand(format!("toggle {}", row_name(&of)))),
            on_clear_search: Rc::new(move || clear("clear".to_owned())),
            on_changed: Rc::new(|| {}),
        }
    }

    fn children(widget: &impl IsA<gtk::Widget>) -> Vec<gtk::Widget> {
        let mut out = Vec::new();
        let mut child = widget.first_child();
        while let Some(next) = child {
            child = next.next_sibling();
            out.push(next);
        }
        out
    }

    fn texts(widget: &gtk::Widget) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(label) = widget.downcast_ref::<gtk::Label>() {
            out.push(label.label().to_string());
        }
        out.extend(children(widget).iter().flat_map(texts));
        out
    }

    fn row(table: &Table, pick: &Pick) -> gtk::Widget {
        row_of(table.rows(), pick).expect("the row")
    }

    fn spin() {
        let context = glib::MainContext::default();
        for _ in 0..50 {
            while context.iteration(false) {}
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn headings_and_cells_stand_on_the_same_grid() {
        gtk::init().expect("a display");
        autark_common::app::install(crate::CSS);
        let table = Table::new(calls(&Told::default()));
        let window = gtk::Window::builder()
            .default_width(1000)
            .default_height(500)
            .build();
        window.add_css_class("activity");
        autark_common::app::adopt(&window);
        window.set_child(Some(table.widget()));
        window.present();
        let mut state = State::default();
        heard(&mut state, reading(1, 10.0, 5.0));
        let right = |widget: &gtk::Widget| {
            let bounds = widget.compute_bounds(table.widget()).expect("laid out");
            (bounds.x() + bounds.width()).round()
        };
        for (page, narrow, wide, card) in [
            (Page::Processor, false, 160, false),
            (Page::Memory, false, 160, false),
            (Page::Energy, true, 128, false),
            (Page::Disk, false, 160, false),
            (Page::Network, false, 160, false),
            // With the card there are five.
            (Page::Processor, false, 132, true),
            (Page::Processor, true, 108, true),
            (Page::Card, false, 160, true),
        ] {
            let mut snapshot = reading(1, 10.0, 5.0);
            snapshot.card = card.then(Card::default);
            heard(&mut state, snapshot.clone());
            state.show_page(page);
            table.update(&View {
                narrow,
                ..View::of(&state)
            });
            spin();
            let pick = if page == Page::Network {
                table.rows().first_child()
            } else {
                row_of(table.rows(), &kiln())
            };
            let cells: Vec<_> = (children(&pick.expect("a row")).into_iter())
                .filter(|cell| cell.has_css_class("number"))
                .collect();
            let headings: Vec<_> = children(table.columns()).split_off(1);
            assert_eq!(cells.len(), page.columns_for(&snapshot).len(), "{page:?}");
            assert_eq!(headings.len(), cells.len(), "{page:?}");
            for (heading, cell) in headings.iter().zip(&cells) {
                assert_eq!((heading.width(), cell.width()), (wide, wide), "{page:?}");
                assert_eq!(right(heading), right(cell), "{page:?}");
            }
        }
    }

    /// Whether GTK holds this name and this "selected" for a screen reader; what it holds instead, when not.
    fn says(widget: &gtk::Widget, name: &str, selected: bool) -> Result<(), String> {
        use gtk::glib::translate::{FromGlibPtrFull, ToGlibPtr};
        let accessible: *mut gtk::ffi::GtkAccessible =
            widget.upcast_ref::<gtk::Accessible>().to_glib_none().0;
        let expected = std::ffi::CString::new(name).expect("a name");
        // SAFETY: GTK's own test calls, given a live accessible and the value type each of the two asks for. Each gives
        // back nothing when the value is as expected, else a string that is ours to free.
        let wrong = unsafe {
            [
                gtk::ffi::gtk_test_accessible_check_property(
                    accessible,
                    gtk::ffi::GTK_ACCESSIBLE_PROPERTY_LABEL,
                    expected.as_ptr(),
                ),
                gtk::ffi::gtk_test_accessible_check_state(
                    accessible,
                    gtk::ffi::GTK_ACCESSIBLE_STATE_SELECTED,
                    std::ffi::c_int::from(selected),
                ),
            ]
            .map(|held| Option::<glib::GString>::from_glib_full(held))
        };
        match wrong {
            [None, None] => Ok(()),
            [label, state] => Err(format!("label {label:?}, selected {state:?}")),
        }
    }

    #[test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn a_screen_reader_hears_each_rows_name_and_which_is_picked() {
        gtk::init().expect("a display");
        let table = Table::new(calls(&Told::default()));
        let mut state = State::default();
        heard(&mut state, reading(1, 10.0, 5.0));
        state.expanded.insert(kiln());
        table.update(&View::of(&state));
        assert_eq!(table.rows().accessible_role(), gtk::AccessibleRole::List);
        let rows = || -> Vec<gtk::Widget> {
            children(table.rows())
                .into_iter()
                .filter(|row| row.has_css_class("row"))
                .collect()
        };
        for row in rows() {
            assert_eq!(row.accessible_role(), gtk::AccessibleRole::ListItem);
        }
        let app = row(&table, &kiln());
        let process = rows()[1].clone();
        assert!(process.has_css_class("process"));
        let name = texts(&process)[0].clone();
        assert_eq!(says(&app, "Kiln", false), Ok(()));
        assert_eq!(says(&process, &name, false), Ok(()));
        // The same widgets say what changed.
        state.picked = Some(kiln());
        table.update(&View::of(&state));
        assert_eq!(says(&app, "Kiln", true), Ok(()));
        assert_eq!(says(&process, &name, false), Ok(()));
        state.picked = Some(Pick::Background);
        let id = match kiln() {
            Pick::App(id) => id,
            other => panic!("{other:?}"),
        };
        let asked = std::collections::HashMap::from([(id, std::time::Instant::now())]);
        table.update(&View {
            quitting: Some(&asked),
            ..View::of(&state)
        });
        // The word beside the name is part of it.
        assert_eq!(says(&app, "Kiln, Closing…", false), Ok(()));
        assert_eq!(
            says(&row(&table, &Pick::Background), "Background", true),
            Ok(())
        );
    }

    #[test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn a_row_survives_an_update_and_shows_the_new_figures() {
        gtk::init().expect("a display");
        let table = Table::new(calls(&Told::default()));
        let mut state = State::default();
        heard(&mut state, reading(1, 10.0, 5.0));
        state.expanded.insert(kiln());
        table.update(&View::of(&state));
        let before = row(&table, &kiln());
        // With no desktop file the picture is a tile with the first letter.
        assert_eq!(texts(table.rows().upcast_ref())[..3], ["Apps", "K", "Kiln"]);
        assert!(
            texts(&before).contains(&"10%".to_owned()),
            "{:?}",
            texts(&before)
        );
        heard(&mut state, reading(2, 42.0, 5.0));
        state.picked = Some(kiln());
        table.update(&View::of(&state));
        assert_eq!(row(&table, &kiln()), before, "the row was rebuilt");
        assert!(
            texts(&before).contains(&"42%".to_owned()),
            "{:?}",
            texts(&before)
        );
        assert!(before.has_css_class("selected"));
        // Its process, the other app, the rule and the folded Background row follow.
        let after: Vec<String> = (children(table.rows()).iter())
            .map(|row| row.widget_name().to_string())
            .collect();
        assert_eq!(after.len(), 6);
        assert!(after[2].starts_with("process:"), "{after:?}");
        assert_eq!(after[4..], ["rule", "background"]);
    }

    #[test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn the_processor_page_has_the_cards_column_and_says_what_idle_is() {
        gtk::init().expect("a display");
        let table = Table::new(calls(&Told::default()));
        let mut state = State::default();
        let mut snapshot = reading(1, 10.0, 5.0);
        snapshot.card = Some(Card::default());
        snapshot.apps[0].card = Some(CardUse {
            busy: Some(0.0),
            memory: None,
        });
        heard(&mut state, snapshot);
        table.update(&View::of(&state));
        let headings = children(table.columns());
        let words: Vec<String> = headings.iter().flat_map(texts).collect();
        assert_eq!(
            words,
            [
                "App",
                "Processor",
                "Graphics card",
                "Memory",
                "Power",
                "Processes"
            ]
        );
        assert_eq!(
            headings[2].tooltip_text().as_deref(),
            Some("Share of the graphics card")
        );
        // The chevron, the name, then the processor's figure and the card's.
        let idle = children(&row(&table, &kiln()))[3].clone();
        assert_eq!(texts(&idle), ["Idle"]);
        assert_eq!(
            idle.tooltip_text().as_deref(),
            Some("Kiln has the graphics card open but isn't using it")
        );
    }

    #[test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn a_heading_sorts_by_its_column_and_says_what_it_is() {
        gtk::init().expect("a display");
        let told = Told::default();
        let table = Table::new(calls(&told));
        let mut state = State::default();
        heard(&mut state, reading(1, 10.0, 5.0));
        table.update(&View::of(&state));
        let headings = children(table.columns());
        let words: Vec<String> = headings.iter().flat_map(texts).collect();
        assert_eq!(words, ["App", "Processor", "Memory", "Power", "Processes"]);
        assert_eq!(
            headings[1].tooltip_text().as_deref(),
            Some("Share of all 1 cores")
        );
        // The arrow is on the sorted one alone.
        let arrows = |headings: &[gtk::Widget]| {
            let arrow = |heading: &gtk::Widget| {
                let words = heading.first_child().expect("its words");
                words
                    .first_child()
                    .expect("a word")
                    .widget_name()
                    .starts_with("sign:")
            };
            headings.iter().map(arrow).collect::<Vec<_>>()
        };
        assert_eq!(arrows(&headings), [false, true, false, false, false]);
        let memory = headings[2].downcast_ref::<gtk::Button>().expect("a button");
        memory.emit_clicked();
        assert_eq!(*told.borrow(), ["sort Memory"]);
        state.sort_by(Column::Memory);
        table.update(&View::of(&state));
        assert_eq!(
            arrows(&children(table.columns())),
            [false, false, true, false, false]
        );
    }

    #[test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn the_keyboard_stays_on_a_row_that_moves_or_has_one_come_in_above() {
        gtk::init().expect("a display");
        let table = Table::new(calls(&Told::default()));
        let window = gtk::Window::new();
        window.set_child(Some(table.widget()));
        window.present();
        let mut state = State::default();
        heard(&mut state, reading(1, 10.0, 5.0));
        table.update(&View::of(&state));
        spin();
        let lantern = row(&table, &Pick::App(scope("lantern")));
        assert!(lantern.grab_focus(), "a row takes the keyboard");
        let focused = || gtk::prelude::GtkWindowExt::focus(&window);
        let place = || (children(table.rows()).iter()).position(|child| *child == lantern);
        assert_eq!(place(), Some(2));
        // It overtakes Kiln.
        heard(&mut state, reading(2, 1.0, 90.0));
        table.update(&View::of(&state));
        spin();
        assert_eq!(place(), Some(1));
        assert_eq!(focused().as_ref(), Some(&lantern));
        // An app comes in above it.
        let mut more = reading(3, 1.0, 90.0);
        let mut chorus = more.apps[0].clone();
        chorus.id = scope("chorus");
        chorus.cgroups = vec![chorus.id.clone()];
        chorus.name = "Chorus".into();
        chorus.cpu = 95.0;
        more.apps.push(chorus);
        heard(&mut state, more);
        table.update(&View::of(&state));
        spin();
        assert_eq!(place(), Some(2));
        assert_eq!(focused().as_ref(), Some(&lantern));
        window.close();
    }

    #[test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn no_rule_stands_over_background_when_no_app_row_does() {
        gtk::init().expect("a display");
        let table = Table::new(calls(&Told::default()));
        let mut state = State::default();
        heard(&mut state, reading(1, 10.0, 5.0));
        let names = || -> Vec<String> {
            (children(table.rows()).iter())
                .map(|child| child.widget_name().to_string())
                .collect()
        };
        state.search("backg");
        table.update(&View::of(&state));
        assert_eq!(names(), ["background"]);
        state.search("");
        table.update(&View::of(&state));
        assert!(names().contains(&"rule".to_owned()), "{:?}", names());
    }

    #[test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn a_key_on_the_list_reaches_the_window() {
        gtk::init().expect("a display");
        let told = Told::default();
        let table = Table::new(calls(&told));
        let mut state = State::default();
        heard(&mut state, reading(1, 10.0, 5.0));
        state.picked = Some(kiln());
        table.update(&View::of(&state));
        let controllers = table.rows().observe_controllers();
        let keys = (0..controllers.n_items())
            .filter_map(|at| controllers.item(at))
            .find_map(|controller| controller.downcast::<gtk::EventControllerKey>().ok())
            .expect("the list's keys");
        let press = |key: gdk::Key| {
            let key = gtk::glib::translate::IntoGlib::into_glib(key);
            let held = gdk::ModifierType::empty();
            keys.emit_by_name::<bool>("key-pressed", &[&key, &0u32, &held])
        };
        assert!(press(gdk::Key::Down));
        assert!(press(gdk::Key::Right));
        assert!(press(gdk::Key::Return));
        assert!(!press(gdk::Key::a));
        assert_eq!(
            *told.borrow(),
            [
                format!("pick app:{}", scope("lantern")),
                format!("toggle app:{}", scope("kiln")),
                format!("details app:{}", scope("kiln")),
            ]
        );
    }

    #[test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn a_search_that_finds_nothing_offers_to_clear_it() {
        gtk::init().expect("a display");
        let told = Told::default();
        let table = Table::new(calls(&told));
        let mut state = State::default();
        heard(&mut state, reading(1, 10.0, 5.0));
        state.search("kilm");
        table.update(&View::of(&state));
        assert!(!table.columns().is_visible());
        let said = texts(table.rows().upcast_ref());
        assert_eq!(said, ["No apps match “kilm”", "Clear search"]);
        let message = table.rows().first_child().expect("the message");
        let button = message.last_child().and_downcast::<gtk::Button>();
        button.expect("a button").emit_clicked();
        assert_eq!(*told.borrow(), ["clear"]);
        state.search("");
        table.update(&View::of(&state));
        assert!(table.columns().is_visible());
    }
}
