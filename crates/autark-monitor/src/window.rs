//! The Activity window: the resources down a full-height sidebar, a toolbar over the sheet, and on the sheet the
//! page's graph and list, or Details. This file holds the frame and what the window is showing. Each part is a module
//! with a `widget()` and an `update(&View)`, which says what happens through callbacks and never calls one from inside
//! its `update`.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use autark_common::stats::{App, Snapshot};
use autark_common::theme;
use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};

use crate::actions::{self, Actions, Host};
use crate::chart::Chart;
use crate::details::Details;
use crate::ports::Entry;
use crate::ports_page::PortsPage;
use crate::sidebar::Sidebar;
use crate::stats::model::{self, Column, Page, Pick};
use crate::stats::{Event, History};
use crate::table::Table;

/// Below this width the sidebar and the columns draw in.
const NARROW: i32 = 1100;
const SIDEBAR: i32 = 232;
const SIDEBAR_NARROW: i32 = 96;

/// What has been heard from `autark-stats`.
#[derive(Debug, PartialEq)]
pub enum Phase {
    /// Nothing yet.
    Waiting,
    /// It isn't running, and there are no figures; the text says why.
    Stopped(String),
    Live,
    /// It stopped after figures were shown: the last ones stay.
    Old,
}

/// What the window is showing, apart from its widgets.
#[derive(Default)]
pub struct State {
    pub page: Page,
    /// Stays picked from page to page.
    pub picked: Option<Pick>,
    /// Whether Details has the sheet.
    pub details: bool,
    pub query: String,
    pub snapshot: Option<Snapshot>,
    pub history: History,
    /// The rows whose processes are shown.
    pub expanded: HashSet<Pick>,
    problem: Option<String>,
    /// The column and direction of each page whose heading was clicked.
    sort: HashMap<Page, (Column, bool)>,
    /// `--cause` came before the first figures.
    cause_asked: bool,
}

impl State {
    pub fn receive(&mut self, event: Event) {
        match event {
            Event::Snapshot(snapshot) => {
                self.history.add(&snapshot);
                self.snapshot = Some(*snapshot);
                self.problem = None;
                if std::mem::take(&mut self.cause_asked) {
                    self.pick_cause();
                }
                self.keep_pick_shown();
            }
            Event::Unavailable(problem) => self.problem = Some(problem),
        }
    }

    pub fn phase(&self) -> Phase {
        match (&self.snapshot, &self.problem) {
            (None, None) => Phase::Waiting,
            (None, Some(problem)) => Phase::Stopped(problem.clone()),
            (Some(_), None) => Phase::Live,
            (Some(_), Some(_)) => Phase::Old,
        }
    }

    pub fn show_page(&mut self, page: Page) {
        self.page = page;
        self.details = false;
        self.cause_asked = false;
        self.keep_pick_shown();
    }

    pub fn search(&mut self, query: &str) {
        query.clone_into(&mut self.query);
        self.keep_pick_shown();
    }

    /// `--cause`: the Processor page with the app its first line names picked, as soon as there are figures.
    pub fn cause(&mut self) {
        self.page = Page::Processor;
        self.query.clear();
        self.details = false;
        self.picked = None;
        self.cause_asked = self.snapshot.is_none();
        self.pick_cause();
    }

    fn pick_cause(&mut self) {
        self.picked = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| model::first_line(Page::Processor, snapshot, None))
            .and_then(|line| line.app);
    }

    /// The column this page is sorted by, and whether the largest is first.
    pub fn sort(&self) -> (Column, bool) {
        self.sort
            .get(&self.page)
            .copied()
            .unwrap_or((self.page.columns()[0], true))
    }

    /// A click on a heading: the largest first (names from A), and the other way round on the next.
    pub fn sort_by(&mut self, column: Column) {
        let (now, descending) = self.sort();
        let descending = if now == column {
            !descending
        } else {
            column != Column::Name
        };
        self.sort.insert(self.page, (column, descending));
    }

    /// The app the first line names, clicked: a search that hides it gives way.
    pub fn pick_from_line(&mut self, pick: Pick) {
        self.query.clear();
        self.picked = Some(pick);
    }

    /// The window was closed: the next one opens with no search and on the list.
    pub fn window_closed(&mut self) {
        self.query.clear();
        self.details = false;
    }

    /// A search that hides the picked app unpicks it.
    fn keep_pick_shown(&mut self) {
        if !lists_apps(self.page) || self.query.is_empty() {
            return;
        }
        let Some(id) = self.picked.as_ref().and_then(picked_app) else {
            return;
        };
        let query = self.query.to_lowercase();
        let hidden = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.apps.iter().find(|app| app.id == id))
            .is_some_and(|app| !matches(app, &query));
        if hidden {
            self.picked = None;
            self.details = false;
        }
    }
}

/// What a part of the window is shown.
// Some of it is read only by parts that are stubs so far.
#[allow(dead_code)]
pub struct View<'a> {
    pub snapshot: Option<&'a Snapshot>,
    pub history: &'a History,
    /// Why `autark-stats` isn't there, when it isn't.
    pub problem: Option<&'a str>,
    pub page: Page,
    pub query: &'a str,
    pub pick: Option<&'a Pick>,
    pub expanded: &'a HashSet<Pick>,
    pub sort: (Column, bool),
    /// The pointer is on the list: its rows keep their places.
    pub hold: bool,
    /// The figures are old: the service stopped after they were read.
    pub stale: bool,
    pub details: bool,
    /// The window is narrow.
    pub narrow: bool,
    /// What listens; `None` until it has been read.
    pub ports: Option<&'a [Entry]>,
    pub ports_count: Option<usize>,
    /// The apps that were asked to quit, by `App::id`, and when.
    pub quitting: Option<&'a HashMap<String, Instant>>,
}

impl<'a> View<'a> {
    /// What `state` says; the rest is the window's own, and empty here.
    pub fn of(state: &'a State) -> Self {
        Self {
            snapshot: state.snapshot.as_ref(),
            history: &state.history,
            problem: state.problem.as_deref(),
            page: state.page,
            query: &state.query,
            pick: state.picked.as_ref(),
            expanded: &state.expanded,
            sort: state.sort(),
            hold: false,
            stale: state.phase() == Phase::Old,
            details: state.details,
            narrow: false,
            ports: None,
            ports_count: None,
            quitting: None,
        }
    }
}

/// A row's menu asked for: what was picked, and where.
pub type Context = dyn Fn(Pick, &gtk::Widget, f64, f64);

/// What the app list and the ports list tell the window.
#[derive(Clone)]
// `on_sort` waits for headings that can be clicked.
#[allow(dead_code)]
pub struct ListCallbacks {
    pub on_pick: Rc<dyn Fn(Pick)>,
    /// A double click, or Enter.
    pub on_activate: Rc<dyn Fn(Pick)>,
    /// A right click on `widget` at `x`, `y`, or the Menu key.
    pub on_context: Rc<Context>,
    /// The pointer came onto the list, or left it.
    pub on_hold: Rc<dyn Fn(bool)>,
    pub on_sort: Rc<dyn Fn(Column)>,
    /// Shows or folds the processes of an app's row, or the Background row.
    pub on_expand: Rc<dyn Fn(Pick)>,
    /// "Clear search", for a search that shows nothing.
    pub on_clear_search: Rc<dyn Fn()>,
    /// Something was done that the next look at the figures may show.
    pub on_changed: Rc<dyn Fn()>,
}

/// Whether the page lists apps: Network and Ports don't.
pub fn lists_apps(page: Page) -> bool {
    !matches!(page, Page::Network | Page::Ports)
}

/// The app a pick is, or belongs to.
pub fn picked_app(pick: &Pick) -> Option<&str> {
    match pick {
        Pick::App(app) | Pick::Process { app, .. } => Some(app),
        Pick::Background => None,
    }
}

/// Whether a search for `query`, in lower case, shows `app`: by its name or one of its processes'.
pub fn matches(app: &App, query: &str) -> bool {
    query.is_empty()
        || app.name.to_lowercase().contains(query)
        || app
            .processes
            .iter()
            .any(|process| process.name.to_lowercase().contains(query))
}

/// The page on Alt and this digit, in the sidebar's order.
pub fn page_for_digit(digit: u32) -> Option<Page> {
    const SIDEBAR: [Option<Page>; 7] = [
        Some(Page::Processor),
        Some(Page::Memory),
        Some(Page::Card),
        Some(Page::Energy),
        Some(Page::Disk),
        Some(Page::Network),
        Some(Page::Ports),
    ];
    *SIDEBAR.get(digit.checked_sub(1)? as usize)?
}

/// Whether the laptop has a graphics card with a page of its own: its readings say something about one.
pub fn has_card(snapshot: Option<&Snapshot>) -> bool {
    snapshot.is_some_and(|s| s.card.is_some())
}

/// The page Alt and this digit go to: none for a page the sidebar leaves out.
pub fn page_for_key(digit: u32, snapshot: Option<&Snapshot>) -> Option<Page> {
    page_for_digit(digit).filter(|page| Page::listed(has_card(snapshot)).contains(page))
}

/// The page `--tab` names: its title in any case, or `cpu`.
pub fn page_named(name: &str) -> Option<Page> {
    if name.eq_ignore_ascii_case("cpu") {
        return Some(Page::Processor);
    }
    Page::ALL
        .into_iter()
        .find(|page| page.title().eq_ignore_ascii_case(name))
}

/// What the sheet says in place of the figures while there are none: a title and a line under it.
pub fn message(view: &View) -> Option<(&'static str, Option<&'static str>)> {
    if view.snapshot.is_some() || view.page == Page::Ports {
        return None;
    }
    Some(match view.problem {
        None => ("Reading your apps…", None),
        Some(_) => (
            "No figures to show",
            Some("The service Activity reads from isn't running. Activity keeps trying."),
        ),
    })
}

#[cfg(test)]
mod shell {
    use autark_common::stats::{Cpu, Process};

    use super::*;

    fn scope(name: &str) -> String {
        format!(
            "user.slice/user-1000.slice/user@1000.service/app.slice/app-autark-{name}-0a1b2c3d.scope"
        )
    }

    /// Two launched apps on 4 cores; Kiln takes `share` percent of the processor.
    pub(crate) fn reading(share: f64) -> Snapshot {
        let app = |name: &str, pid: u32, share: f64| {
            let id = scope(&name.to_lowercase());
            App {
                cgroups: vec![id.clone()],
                id,
                name: name.into(),
                cpu: share * 4.0,
                processes: vec![Process {
                    pid,
                    name: format!("{}-worker", name.to_lowercase()),
                    ..Process::default()
                }],
                ..App::default()
            }
        };
        Snapshot {
            cpu: Cpu {
                total: share,
                cores: vec![share; 4],
                temperature: None,
            },
            apps: vec![
                app("Kiln", 9_000_001, share),
                app("Lantern", 9_000_002, 2.0),
            ],
            ..Snapshot::default()
        }
    }

    fn heard(state: &mut State, snapshot: Snapshot) {
        state.receive(Event::Snapshot(Box::new(snapshot)));
    }

    fn kiln() -> Option<Pick> {
        Some(Pick::App(scope("kiln")))
    }

    #[test]
    fn what_has_been_heard_says_which_state_shows() {
        let mut state = State::default();
        assert_eq!(state.page, Page::Processor);
        assert_eq!(state.phase(), Phase::Waiting);
        state.receive(Event::Unavailable("no service".into()));
        assert_eq!(state.phase(), Phase::Stopped("no service".into()));
        heard(&mut state, reading(10.0));
        assert_eq!(state.phase(), Phase::Live);
        // The last figures stay.
        state.receive(Event::Unavailable("it stopped".into()));
        assert_eq!(state.phase(), Phase::Old);
        assert!(state.snapshot.is_some());
    }

    #[test]
    fn a_search_that_hides_the_picked_app_unpicks_it() {
        let mut state = State::default();
        heard(&mut state, reading(10.0));
        state.picked = kiln();
        state.search("ki");
        assert_eq!(state.picked, kiln());
        // By one of its processes' names too.
        state.search("kiln-worker");
        assert_eq!(state.picked, kiln());
        state.search("lantern");
        assert_eq!(state.picked, None);
    }

    #[test]
    fn a_search_hides_nothing_where_no_apps_are_listed() {
        let mut state = State::default();
        heard(&mut state, reading(10.0));
        state.picked = kiln();
        state.show_page(Page::Ports);
        state.search("8939");
        assert_eq!(state.picked, kiln());
        // Back among the apps, the search hides it.
        state.show_page(Page::Memory);
        assert_eq!(state.picked, None);
    }

    #[test]
    fn a_pick_from_the_first_line_clears_a_search_that_hides_it() {
        let mut state = State::default();
        heard(&mut state, reading(10.0));
        state.search("lantern");
        state.pick_from_line(Pick::App(scope("kiln")));
        assert_eq!(state.query, "");
        assert_eq!(state.picked, kiln());
    }

    #[test]
    fn a_closed_window_forgets_the_search_and_details() {
        let mut state = State::default();
        heard(&mut state, reading(10.0));
        state.picked = kiln();
        state.search("kiln");
        state.details = true;
        state.window_closed();
        assert_eq!((state.query.as_str(), state.details), ("", false));
    }

    #[test]
    fn the_picked_app_stays_picked_from_page_to_page_and_details_closes() {
        let mut state = State::default();
        heard(&mut state, reading(10.0));
        state.picked = kiln();
        state.details = true;
        state.show_page(Page::Disk);
        assert_eq!((state.page, state.details), (Page::Disk, false));
        assert_eq!(state.picked, kiln());
    }

    #[test]
    fn cause_waits_for_the_figures_and_picks_the_app_they_name() {
        let mut state = State::default();
        state.show_page(Page::Disk);
        state.cause();
        assert_eq!((state.page, &state.picked), (Page::Processor, &None));
        heard(&mut state, reading(80.0));
        assert_eq!(state.picked, kiln());
        // Once: a later reading leaves the pick to the person.
        state.picked = None;
        heard(&mut state, reading(80.0));
        assert_eq!(state.picked, None);
    }

    #[test]
    fn cause_on_an_open_window_leaves_where_it_was() {
        let mut state = State::default();
        heard(&mut state, reading(80.0));
        state.show_page(Page::Memory);
        state.search("lantern");
        state.details = true;
        state.cause();
        assert_eq!(state.page, Page::Processor);
        assert_eq!((state.query.as_str(), state.details), ("", false));
        assert_eq!(state.picked, kiln());
    }

    #[test]
    fn cause_picks_nothing_when_no_app_is_named() {
        let mut state = State::default();
        heard(&mut state, reading(10.0));
        state.picked = kiln();
        state.cause();
        assert_eq!(state.picked, None);
    }

    #[test]
    fn a_heading_sorts_largest_first_and_again_turns_it_round() {
        let mut state = State::default();
        assert_eq!(state.sort(), (Column::Processor, true));
        state.sort_by(Column::Memory);
        assert_eq!(state.sort(), (Column::Memory, true));
        state.sort_by(Column::Memory);
        assert_eq!(state.sort(), (Column::Memory, false));
        // Names start at A, and each page keeps its own.
        state.sort_by(Column::Name);
        assert_eq!(state.sort(), (Column::Name, false));
        state.show_page(Page::Disk);
        assert_eq!(state.sort(), (Column::Read, true));
        state.show_page(Page::Processor);
        assert_eq!(state.sort(), (Column::Name, false));
    }

    #[test]
    fn alt_and_a_digit_go_down_the_sidebar() {
        let pages: Vec<Option<Page>> = (1..=8).map(page_for_digit).collect();
        assert_eq!(
            pages,
            [
                Some(Page::Processor),
                Some(Page::Memory),
                Some(Page::Card),
                Some(Page::Energy),
                Some(Page::Disk),
                Some(Page::Network),
                Some(Page::Ports),
                None,
            ]
        );
    }

    #[test]
    fn the_graphics_cards_key_does_nothing_on_a_laptop_without_one() {
        let laptop = reading(10.0);
        assert_eq!(page_for_key(3, Some(&laptop)), None);
        assert_eq!(page_for_key(3, None), None);
        assert_eq!(page_for_key(2, None), Some(Page::Memory));
        assert_eq!(page_for_key(4, Some(&laptop)), Some(Page::Energy));
    }

    #[test]
    fn a_laptop_with_a_graphics_card_has_its_key() {
        let mut laptop = reading(10.0);
        laptop.card = Some(Default::default());
        assert_eq!(page_for_key(3, Some(&laptop)), Some(Page::Card));
    }

    #[test]
    fn a_tab_is_named_by_its_page_or_by_cpu() {
        assert_eq!(page_named("cpu"), Some(Page::Processor));
        assert_eq!(page_named("Processor"), Some(Page::Processor));
        assert_eq!(page_named("ports"), Some(Page::Ports));
        assert_eq!(page_named("bogus"), None);
    }

    #[test]
    fn with_no_figures_the_sheet_says_why() {
        let mut state = State::default();
        let waiting = message(&View::of(&state));
        assert_eq!(waiting, Some(("Reading your apps…", None)));
        state.receive(Event::Unavailable("no service".into()));
        assert_eq!(
            message(&View::of(&state)),
            Some((
                "No figures to show",
                Some("The service Activity reads from isn't running. Activity keeps trying.")
            ))
        );
        // The ports are read by Activity itself, so their page is shown anyway.
        state.show_page(Page::Ports);
        assert_eq!(message(&View::of(&state)), None);
        state.show_page(Page::Processor);
        heard(&mut state, reading(10.0));
        assert_eq!(message(&View::of(&state)), None);
    }
}

/// The window's parts.
struct Ui {
    side: gtk::Box,
    name: gtk::Label,
    sidebar: Sidebar,
    title: gtk::Label,
    actions: Actions,
    search: gtk::SearchEntry,
    message: gtk::Box,
    message_title: gtk::Label,
    message_body: gtk::Label,
    chart: Chart,
    table: Table,
    ports: PortsPage,
    details: Details,
    /// Whether Details had the sheet at the last look.
    details_shown: Cell<bool>,
}

impl Ui {
    fn show(&self, view: &View) {
        let width = if view.narrow { SIDEBAR_NARROW } else { SIDEBAR };
        self.side.set_size_request(width, -1);
        self.name.set_visible(!view.narrow);
        self.title.set_label(view.page.title());
        self.sidebar.update(view);
        self.actions.update(view);

        let message = message(view).filter(|_| !view.details);
        self.message.set_visible(message.is_some());
        if let Some((title, body)) = message {
            self.message_title.set_label(title);
            self.message_body.set_visible(body.is_some());
            self.message_body.set_label(body.unwrap_or_default());
            self.message.set_tooltip_text(view.problem);
        }
        let figures = view.snapshot.is_some() && view.page != Page::Ports && !view.details;
        self.chart.widget().set_visible(figures);
        self.table.widget().set_visible(figures);
        self.ports
            .widget()
            .set_visible(view.page == Page::Ports && !view.details);
        self.details.widget().set_visible(view.details);
        if self.details_shown.replace(view.details) && !view.details {
            self.details.close();
        }
        if figures {
            self.chart.update(view);
            self.table.update(view);
        } else if view.details {
            self.details.update(view);
        } else if view.page == Page::Ports {
            self.ports.update(view);
        }
    }
}

pub struct Monitor {
    window: RefCell<Option<gtk::ApplicationWindow>>,
    app: gtk::Application,
    state: RefCell<State>,
    ui: RefCell<Option<Rc<Ui>>>,
    hold: Cell<bool>,
    narrow: Cell<bool>,
    /// What listens, read off the main thread: reading it walks every open file of every process. Kept when the
    /// service is down, since Activity reads it itself.
    ports: RefCell<Option<Vec<Entry>>>,
    ports_busy: Cell<bool>,
    ports_at: Cell<Option<Instant>>,
}

impl Monitor {
    pub fn new(app: &gtk::Application) -> Rc<Self> {
        let monitor = Self::unfed(app);
        let weak = Rc::downgrade(&monitor);
        crate::stats::follow(move |event| {
            if let Some(monitor) = weak.upgrade() {
                monitor.state.borrow_mut().receive(event);
                monitor.refresh();
            }
        });
        monitor
    }

    /// One that hears nothing from `autark-stats`: the tests give it their own readings.
    fn unfed(app: &gtk::Application) -> Rc<Self> {
        Rc::new(Self {
            window: RefCell::default(),
            app: app.clone(),
            state: RefCell::default(),
            ui: RefCell::default(),
            hold: Cell::new(false),
            narrow: Cell::new(false),
            ports: RefCell::default(),
            ports_busy: Cell::new(false),
            ports_at: Cell::new(None),
        })
    }

    /// Goes to the page with this name (`--tab ports`); a name that isn't one is ignored.
    pub fn select_tab(self: &Rc<Self>, name: &str) {
        if let Some(page) = page_named(name) {
            self.show_page(page);
        }
    }

    /// Goes to what the alert is about (`--cause`), in the open window.
    pub fn open_cause(&self) {
        self.state.borrow_mut().cause();
        self.empty_entry();
        self.refresh();
    }

    fn clear_search(&self) {
        self.state.borrow_mut().search("");
        self.empty_entry();
        self.refresh();
    }

    /// The first line's app was clicked.
    fn pick_from_line(&self, pick: Pick) {
        self.state.borrow_mut().pick_from_line(pick);
        self.empty_entry();
        self.refresh();
    }

    /// Empties the search field. Called with the state free: an emptied entry says so at once.
    fn empty_entry(&self) {
        let ui = self.ui.borrow().clone();
        if let Some(ui) = ui {
            ui.search.set_text("");
        }
    }

    pub fn has_snapshot(&self) -> bool {
        self.state.borrow().snapshot.is_some()
    }

    pub fn show_window(self: &Rc<Self>) {
        if let Some(window) = &*self.window.borrow() {
            window.present();
            return;
        }
        let window = self.build();
        window.present();
        self.window.replace(Some(window));
        self.refresh();
        self.load_ports();
    }

    /// The force-quit dialog, over the window if it's open.
    pub fn show_force_quit(self: &Rc<Self>) {
        let picked = self.state.borrow().picked.clone();
        actions::open_force_quit(&self.host(), picked.as_ref());
    }

    /// The Quit apps dialog, over the window if it's open.
    pub fn show_quit_apps(self: &Rc<Self>) {
        actions::open_quit_apps(&self.host());
    }

    /// What the actions are lent.
    fn host(self: &Rc<Self>) -> Host {
        let window = Rc::downgrade(self);
        let apps = Rc::downgrade(self);
        let flagged = Rc::downgrade(self);
        let old = Rc::downgrade(self);
        let details = Rc::downgrade(self);
        let changed = Rc::downgrade(self);
        Host {
            app: self.app.clone(),
            window: Box::new(move || {
                let monitor = window.upgrade()?;
                let window = monitor.window.borrow().clone()?;
                Some(window.upcast())
            }),
            apps: Rc::new(move || {
                apps.upgrade()
                    .and_then(|monitor| {
                        let state = monitor.state.borrow();
                        state.snapshot.as_ref().map(|s| s.apps.clone())
                    })
                    .unwrap_or_default()
            }),
            flagged: Rc::new(move |id| {
                flagged
                    .upgrade()
                    .is_some_and(|monitor| monitor.state.borrow().history.flag(id).is_some())
            }),
            figures_old: Rc::new(move || {
                old.upgrade()
                    .is_none_or(|monitor| monitor.state.borrow().phase() != Phase::Live)
            }),
            details: Box::new(move || {
                if let Some(monitor) = details.upgrade() {
                    let open = monitor.state.borrow().details;
                    if open {
                        monitor.close_details();
                    } else {
                        monitor.open_details();
                    }
                }
            }),
            changed: Rc::new(move || {
                if let Some(monitor) = changed.upgrade() {
                    monitor.refresh();
                }
            }),
        }
    }

    /// A callback that does `act` while the window's state is still there.
    fn hook<T>(self: &Rc<Self>, act: impl Fn(&Rc<Self>, T) + 'static) -> impl Fn(T) + 'static {
        let weak = Rc::downgrade(self);
        move |value| {
            if let Some(monitor) = weak.upgrade() {
                act(&monitor, value);
            }
        }
    }

    fn list_callbacks(self: &Rc<Self>) -> ListCallbacks {
        let context = Rc::downgrade(self);
        let changed = self.hook(|monitor, ()| monitor.refresh());
        let clear = self.hook(|monitor, ()| monitor.clear_search());
        ListCallbacks {
            on_pick: Rc::new(self.hook(|monitor, pick| monitor.pick(pick))),
            on_activate: Rc::new(self.hook(|monitor, pick| {
                monitor.pick(pick);
                monitor.open_details();
            })),
            on_context: Rc::new(move |pick: Pick, widget: &gtk::Widget, x, y| {
                if let Some(monitor) = context.upgrade() {
                    monitor.pick(pick.clone());
                    let ui = monitor.ui.borrow().clone();
                    if let Some(ui) = ui {
                        ui.actions.context(&pick, widget, x, y);
                    }
                }
            }),
            on_hold: Rc::new(self.hook(|monitor, hold| monitor.hold.set(hold))),
            on_sort: Rc::new(self.hook(|monitor, column| {
                monitor.state.borrow_mut().sort_by(column);
                monitor.refresh();
            })),
            on_expand: Rc::new(self.hook(|monitor, pick| {
                let mut state = monitor.state.borrow_mut();
                if !state.expanded.remove(&pick) {
                    state.expanded.insert(pick);
                }
                drop(state);
                monitor.refresh();
            })),
            on_clear_search: Rc::new(move || clear(())),
            on_changed: Rc::new(move || changed(())),
        }
    }

    fn show_page(self: &Rc<Self>, page: Page) {
        self.state.borrow_mut().show_page(page);
        self.refresh();
        self.load_ports();
    }

    fn pick(&self, pick: Pick) {
        self.state.borrow_mut().picked = Some(pick);
        self.refresh();
    }

    /// Gives the sheet to Details of the picked app, if an app is picked.
    fn open_details(&self) {
        let pick = {
            let mut state = self.state.borrow_mut();
            let pick = state.picked.clone().filter(|pick| {
                lists_apps(state.page) && state.snapshot.is_some() && picked_app(pick).is_some()
            });
            state.details = pick.is_some();
            pick
        };
        let ui = self.ui.borrow().clone();
        if let (Some(ui), Some(pick)) = (ui, pick) {
            ui.details.open(&pick);
        }
        self.refresh();
    }

    fn close_details(&self) {
        self.state.borrow_mut().details = false;
        self.refresh();
    }

    fn build(self: &Rc<Self>) -> gtk::ApplicationWindow {
        let window = gtk::ApplicationWindow::builder()
            .application(&self.app)
            .title("Activity")
            .default_width(1240)
            .default_height(720)
            .build();
        window.add_css_class("activity");
        autark_common::app::adopt(&window);
        window.add_css_class("app-pane");
        window.set_size_request(960, 540);
        // No title bar: the window buttons sit at the top of the sidebar, or in Linen at the toolbar's end.
        window.set_titlebar(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));

        let on_page = self.hook(|monitor, page| monitor.show_page(page));
        let sidebar = Sidebar::new(on_page);
        let chart = Chart::new(self.hook(|monitor, pick| monitor.pick_from_line(pick)));
        let lists = self.list_callbacks();
        let table = Table::new(lists.clone());
        let ports = PortsPage::new(lists);
        let actions = Actions::new(self.host());
        let close = self.hook(|monitor, ()| monitor.close_details());
        let details = Details::new(move || close(()));

        let name = gtk::Label::new(Some("Activity"));
        name.add_css_class("app-title");
        name.add_css_class("app-name");
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        head.add_css_class("side-head");
        head.append(&name);
        let side = gtk::Box::new(gtk::Orientation::Vertical, 0);
        side.add_css_class("side");
        side.set_hexpand(false);
        side.append(&gtk::WindowHandle::builder().child(&head).build());
        side.append(sidebar.widget());

        let title = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(pango::EllipsizeMode::End)
            .build();
        title.add_css_class("page-title");
        let search = gtk::SearchEntry::builder()
            .placeholder_text("Search")
            .width_request(160)
            .max_width_chars(12)
            .valign(gtk::Align::Center)
            .build();
        search.add_css_class("app-search");
        let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        toolbar.add_css_class("app-header");
        toolbar.add_css_class("toolbar");
        toolbar.append(&title);
        toolbar.append(actions.widget());
        toolbar.append(&search);
        place_controls(&head, &toolbar);

        let message_title = gtk::Label::new(None);
        message_title.add_css_class("sheet-message-title");
        let message_body = gtk::Label::builder()
            .wrap(true)
            .justify(gtk::Justification::Center)
            .build();
        message_body.add_css_class("sheet-message-body");
        let message = gtk::Box::new(gtk::Orientation::Vertical, 8);
        message.add_css_class("sheet-message");
        message.set_vexpand(true);
        message.set_valign(gtk::Align::Center);
        message.append(&message_title);
        message.append(&message_body);

        let sheet = gtk::Box::new(gtk::Orientation::Vertical, 0);
        sheet.add_css_class("app-content");
        sheet.add_css_class("app-sheet");
        sheet.set_overflow(gtk::Overflow::Hidden);
        sheet.set_vexpand(true);
        sheet.append(&message);
        sheet.append(chart.widget());
        sheet.append(table.widget());
        sheet.append(ports.widget());
        sheet.append(details.widget());

        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        column.set_hexpand(true);
        column.append(&gtk::WindowHandle::builder().child(&toolbar).build());
        column.append(&sheet);
        let frame = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        frame.append(&side);
        frame.append(&column);

        // Nothing is drawn on it: it says how wide the window is.
        let width = gtk::DrawingArea::new();
        width.set_can_target(false);
        let weak = Rc::downgrade(self);
        width.connect_resize(move |_, width, _| {
            let weak = weak.clone();
            // Sizes can't be changed while they are being given out.
            glib::idle_add_local_once(move || {
                if let Some(monitor) = weak.upgrade()
                    && monitor.narrow.replace(width < NARROW) != (width < NARROW)
                {
                    monitor.refresh();
                }
            });
        });
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&frame));
        overlay.add_overlay(&width);
        window.set_child(Some(&overlay));

        let weak = Rc::downgrade(self);
        search.connect_search_changed(move |entry| {
            if let Some(monitor) = weak.upgrade() {
                monitor.state.borrow_mut().search(&entry.text());
                monitor.refresh();
            }
        });
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, held| match weak.upgrade() {
            Some(monitor) => monitor.key(key, held),
            None => glib::Propagation::Proceed,
        });
        window.add_controller(keys);
        let weak = Rc::downgrade(self);
        window.connect_close_request(move |_| {
            if let Some(monitor) = weak.upgrade() {
                monitor.window.replace(None);
                monitor.ui.replace(None);
                monitor.state.borrow_mut().window_closed();
                monitor.hold.set(false);
            }
            glib::Propagation::Proceed
        });

        let ui = Rc::new(Ui {
            side,
            name,
            sidebar,
            title,
            actions,
            search,
            message,
            message_title,
            message_body,
            chart,
            table,
            ports,
            details,
            details_shown: Cell::new(false),
        });
        // The sidebar counts the ports, so they are looked at for as long as the window is there.
        let (weak, shown) = (Rc::downgrade(self), Rc::downgrade(&ui));
        glib::timeout_add_local(Duration::from_secs(1), move || {
            match (weak.upgrade(), shown.upgrade()) {
                (Some(monitor), Some(_)) => {
                    monitor.load_ports();
                    glib::ControlFlow::Continue
                }
                _ => glib::ControlFlow::Break,
            }
        });
        self.ui.replace(Some(ui));
        window
    }

    /// Alt+1 to 7 go to the pages, Ctrl+F to the search, and Escape leaves Details.
    fn key(self: &Rc<Self>, key: gdk::Key, held: gdk::ModifierType) -> glib::Propagation {
        let digit = key.to_unicode().and_then(|c| c.to_digit(10));
        let page =
            digit.and_then(|digit| page_for_key(digit, self.state.borrow().snapshot.as_ref()));
        if held.contains(gdk::ModifierType::ALT_MASK)
            && let Some(page) = page
        {
            self.show_page(page);
        } else if held.contains(gdk::ModifierType::CONTROL_MASK)
            && matches!(key, gdk::Key::f | gdk::Key::F)
        {
            let ui = self.ui.borrow().clone();
            if let Some(ui) = ui {
                ui.search.grab_focus();
            }
        } else if key == gdk::Key::Escape && self.state.borrow().details {
            self.close_details();
        } else {
            return glib::Propagation::Proceed;
        }
        glib::Propagation::Stop
    }

    /// Shows the latest.
    fn refresh(&self) {
        let Some(ui) = self.ui.borrow().clone() else {
            return;
        };
        let quitting = ui.actions.quitting();
        let state = self.state.borrow();
        let ports = self.ports.borrow();
        ui.show(&View {
            hold: self.hold.get(),
            narrow: self.narrow.get(),
            ports: ports.as_deref(),
            ports_count: ports.as_ref().map(Vec::len),
            quitting: Some(&quitting),
            ..View::of(&state)
        });
    }

    /// Reads what listens in a thread and shows it when it's done: every second on the Ports page, else every ten.
    fn load_ports(self: &Rc<Self>) {
        let age = match self.state.borrow().page {
            Page::Ports => Duration::from_millis(900),
            _ => Duration::from_secs(10),
        };
        let recent = self.ports_at.get().is_some_and(|at| at.elapsed() < age);
        if self.ports_busy.get() || recent {
            return;
        }
        self.ports_busy.set(true);
        self.ports_at.set(Some(Instant::now()));
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let root = crate::ports::proc_root();
            let list = gio::spawn_blocking(move || crate::ports::list(&root))
                .await
                .unwrap_or_default();
            if let Some(monitor) = weak.upgrade() {
                monitor.ports.replace(Some(list));
                monitor.ports_busy.set(false);
                monitor.refresh();
            }
        });
    }
}

/// The window buttons: at the top of the sidebar as Frost's dots, else at the end of the toolbar.
fn place_controls(head: &gtk::Box, toolbar: &gtk::Box) {
    let controls = autark_common::chrome::controls(true);
    let (head, toolbar, weak) = (head.downgrade(), toolbar.downgrade(), controls.downgrade());
    // Weak: the listener outlives the window.
    let place = move |dots: bool| {
        let (Some(head), Some(toolbar), Some(controls)) =
            (head.upgrade(), toolbar.upgrade(), weak.upgrade())
        else {
            return;
        };
        if let Some(parent) = controls.parent().and_downcast::<gtk::Box>() {
            parent.remove(&controls);
        }
        if dots {
            head.remove_css_class("bare");
            head.prepend(&controls);
        } else {
            head.add_css_class("bare");
            toolbar.append(&controls);
        }
    };
    place(theme::look().theme.dots());
    theme::on_change(move |look| place(look.theme.dots()));
}
/// The app's own icon from its desktop file, or a tile with its first letter.
pub fn app_icon(app: &App, size: i32) -> gtk::Widget {
    if let Some(icon) = app.desktop_id.as_deref().and_then(desktop_icon) {
        let image = gtk::Image::from_gicon(&icon);
        image.set_pixel_size(size);
        image.set_valign(gtk::Align::Center);
        return image.upcast();
    }
    let letter = app
        .name
        .chars()
        .next()
        .map(|c| c.to_string())
        .unwrap_or_default();
    let tile = gtk::Label::new(Some(&letter));
    tile.add_css_class("tile");
    tile.set_size_request(size, size);
    tile.set_valign(gtk::Align::Center);
    tile.upcast()
}

/// A desktop file's icon, looked up once per app: rows are rebuilt every second.
fn desktop_icon(desktop_id: &str) -> Option<gio::Icon> {
    thread_local! {
        static ICONS: RefCell<std::collections::HashMap<String, Option<gio::Icon>>> = RefCell::default();
    }
    ICONS.with_borrow_mut(|icons| {
        icons
            .entry(desktop_id.to_owned())
            .or_insert_with(|| {
                gio::AppInfo::all()
                    .into_iter()
                    .find(|info| info.id().as_deref() == Some(desktop_id))
                    .and_then(|info| info.icon())
            })
            .clone()
    })
}

/// Which of the old children each new one keeps, by their keys: the one next in line if it is the same, else, for a
/// `named` one, the same one wherever it is. So a widget that moved, or that another came in above, is still itself,
/// and keeps the keyboard focus.
fn keeps<K: PartialEq>(old: &[K], new: &[K], named: impl Fn(&K) -> bool) -> Vec<Option<usize>> {
    let mut free = vec![true; old.len()];
    let mut keep = |key: &K| {
        let next = free.iter().position(|free| *free);
        let found = next.filter(|&at| old[at] == *key).or_else(|| {
            let same = |at: &usize| free[*at] && old[*at] == *key;
            named(key).then(|| (0..old.len()).find(same)).flatten()
        });
        if let Some(at) = found {
            free[at] = false;
        }
        found
    };
    new.iter().map(&mut keep).collect()
}

/// Makes `target`'s children look like `fresh`'s, keeping each one that is the same kind of widget with the same name and
/// changing only its text, icon, classes and the like; the rest are swapped for the new ones. `fresh` ends up empty. A
/// widget's name is its key: one whose handlers hold something (an app's id, a pid) is named after it.
pub fn patch(target: &gtk::Box, fresh: &gtk::Box) {
    let (old, new) = (children(target), children(fresh));
    let key = |widget: &gtk::Widget| (widget.type_(), widget.widget_name());
    let keys = |widgets: &[gtk::Widget]| widgets.iter().map(key).collect::<Vec<_>>();
    // A widget never given a name answers with its type's.
    let kept = keeps(&keys(&old), &keys(&new), |(kind, name)| {
        name.as_str() != kind.name()
    });
    let mut before: Option<gtk::Widget> = None;
    for (new, kept) in new.into_iter().zip(kept) {
        fresh.remove(&new);
        let child = match kept {
            Some(at) => {
                // Moved within its box, a widget stays in the window and keeps the focus.
                target.reorder_child_after(&old[at], before.as_ref());
                sync(&old[at], &new);
                old[at].clone()
            }
            None => {
                target.insert_child_after(&new, before.as_ref());
                new
            }
        };
        before = Some(child);
    }
    // What is left after the last was wanted nowhere.
    let after = |before: &Option<gtk::Widget>| match before {
        Some(last) => last.next_sibling(),
        None => target.first_child(),
    };
    while let Some(gone) = after(&before) {
        target.remove(&gone);
    }
}

fn children(of: &gtk::Box) -> Vec<gtk::Widget> {
    std::iter::successors(of.first_child(), |child| child.next_sibling()).collect()
}

fn same(old: &gtk::Widget, new: &gtk::Widget) -> bool {
    old.type_() == new.type_() && old.widget_name() == new.widget_name()
}

fn sync(old: &gtk::Widget, new: &gtk::Widget) {
    let classes = new.css_classes();
    if old.css_classes() != classes {
        old.set_css_classes(
            &classes
                .iter()
                .map(|class| class.as_str())
                .collect::<Vec<_>>(),
        );
    }
    if old.is_sensitive() != new.is_sensitive() {
        old.set_sensitive(new.is_sensitive());
    }
    if old.tooltip_text() != new.tooltip_text() {
        old.set_tooltip_text(new.tooltip_text().as_deref());
    }
    // A column's width is its own on each tab.
    let size = (new.width_request(), new.height_request());
    if (old.width_request(), old.height_request()) != size {
        old.set_size_request(size.0, size.1);
    }
    if let (Some(old), Some(new)) = (
        old.downcast_ref::<gtk::Label>(),
        new.downcast_ref::<gtk::Label>(),
    ) {
        if old.label() != new.label() {
            old.set_label(&new.label());
        }
    } else if let (Some(old), Some(new)) = (
        old.downcast_ref::<gtk::Image>(),
        new.downcast_ref::<gtk::Image>(),
    ) {
        if let Some(icon) = new.icon_name()
            && old.icon_name().as_ref() != Some(&icon)
        {
            old.set_icon_name(Some(&icon));
        }
    } else if let (Some(old), Some(new)) = (
        old.downcast_ref::<gtk::Button>(),
        new.downcast_ref::<gtk::Button>(),
    ) {
        match (old.child(), new.child()) {
            (Some(kept), Some(child)) if same(&kept, &child) => sync(&kept, &child),
            (_, child) => old.set_child(child.as_ref()),
        }
    } else if let (Some(old), Some(new)) = (
        old.downcast_ref::<gtk::Box>(),
        new.downcast_ref::<gtk::Box>(),
    ) {
        patch(old, new);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one_app(cpu: f64) -> Event {
        Event::Snapshot(Box::new(Snapshot {
            apps: vec![App {
                id: "/app.slice/a.scope".into(),
                name: "A".into(),
                cpu,
                ..App::default()
            }],
            ..Snapshot::default()
        }))
    }

    #[test]
    fn a_named_child_is_kept_wherever_it_went_and_an_unnamed_one_only_in_its_place() {
        // A leading underscore stands for a widget with no name of its own.
        let kept = |old: &[&str], new: &[&str]| keeps(old, new, |key| !key.starts_with('_'));
        assert_eq!(
            kept(&["a", "b", "c"], &["c", "a", "b"]),
            [Some(2), Some(0), Some(1)]
        );
        assert_eq!(
            kept(&["a", "b"], &["new", "a", "b"]),
            [None, Some(0), Some(1)]
        );
        assert_eq!(
            kept(&["a", "b"], &["_notice", "a", "b"]),
            [None, Some(0), Some(1)]
        );
        assert_eq!(kept(&["a", "b"], &["b"]), [Some(1)]);
        assert_eq!(kept(&["x", "x"], &["x", "x"]), [Some(0), Some(1)]);
        assert_eq!(
            kept(&["_words", "_box"], &["_box", "_words"]),
            [None, Some(0)]
        );
    }

    #[test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn a_row_still_there_after_an_update_is_the_same_row_with_new_numbers() {
        gtk::init().expect("a display");
        let app = gtk::Application::new(None::<&str>, Default::default());
        app.register(None::<&gio::Cancellable>)
            .expect("an application with no ID registers without a bus");
        let monitor = Monitor::unfed(&app);
        monitor.state.borrow_mut().receive(one_app(5.0));
        let _window = monitor.build();
        monitor.refresh();
        let ui = monitor.ui.borrow().clone().expect("the parts");
        // This program was not launched as an app: it is in the Background row, at the end of the list.
        let row = ui.table.rows().last_child().expect("a row");
        monitor.state.borrow_mut().receive(one_app(42.0));
        monitor.refresh();
        assert_eq!(
            ui.table.rows().last_child().as_ref(),
            Some(&row),
            "the row was rebuilt"
        );
        assert!(texts(&row).contains(&"42%".to_owned()), "{:?}", texts(&row));
        // A page with other columns gives the headers their own widths.
        monitor.show_page(Page::Memory);
        let last = ui.table.columns().last_child().expect("a header");
        assert_eq!(last.width_request(), 160);
    }

    /// An application and a window's state with one app, picked.
    fn picked() -> (gtk::Application, Rc<Monitor>) {
        gtk::init().expect("a display");
        let app = gtk::Application::new(None::<&str>, Default::default());
        app.register(None::<&gio::Cancellable>)
            .expect("an application with no ID registers without a bus");
        let monitor = Monitor::unfed(&app);
        monitor.state.borrow_mut().receive(one_app(5.0));
        monitor.state.borrow_mut().picked = Some(Pick::App("/app.slice/a.scope".into()));
        (app, monitor)
    }

    #[test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn details_is_told_once_that_it_was_left() {
        let (_app, monitor) = picked();
        let _window = monitor.build();
        monitor.refresh();
        let ui = monitor.ui.borrow().clone().expect("the parts");
        assert_eq!(ui.details.closes.get(), 0);
        monitor.open_details();
        monitor.show_page(Page::Memory);
        monitor.refresh();
        monitor.refresh();
        assert_eq!(ui.details.closes.get(), 1);
    }

    #[test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn the_search_is_emptied_by_clear_search_and_by_closing_the_window() {
        let (_app, monitor) = picked();
        monitor.show_window();
        let ui = monitor.ui.borrow().clone().expect("the parts");
        let search = |text: &str| {
            ui.search.set_text(text);
            monitor.state.borrow_mut().search(text);
        };
        search("nothing");
        (monitor.list_callbacks().on_clear_search)();
        assert_eq!(ui.search.text(), "");
        assert_eq!(monitor.state.borrow().query, "");

        monitor.state.borrow_mut().picked = Some(Pick::App("/app.slice/a.scope".into()));
        monitor.open_details();
        search("a");
        monitor.hold.set(true);
        let window = monitor.window.borrow().clone().expect("the window");
        window.close();
        assert_eq!(monitor.state.borrow().query, "");
        assert!(!monitor.state.borrow().details);
        assert!(!monitor.hold.get());
    }

    fn texts(widget: &gtk::Widget) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(label) = widget.downcast_ref::<gtk::Label>() {
            out.push(label.label().to_string());
        }
        let mut child = widget.first_child();
        while let Some(next) = child {
            out.extend(texts(&next));
            child = next.next_sibling();
        }
        out
    }
}

/// Frost's window is one pane: the frame on the glass, the content on a sheet. Needs a display and a throwaway HOME
/// (tests/look/session.sh).
#[cfg(test)]
mod pane {
    use super::*;
    use crate::pane_check as check;

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn frosts_window_is_one_pane() {
        let app = check::frost_app("org.autark.Activity.PaneTest", crate::CSS);
        let monitor = Monitor::unfed(&app);
        monitor
            .state
            .borrow_mut()
            .receive(Event::Snapshot(Box::new(Snapshot {
                apps: vec![App {
                    id: "/app.slice/a.scope".into(),
                    name: "A".into(),
                    cpu: 5.0,
                    ..App::default()
                }],
                ..Snapshot::default()
            })));
        let window = monitor.build();
        window.present();
        monitor.refresh();
        check::spin();
        let palette = theme::look().palette.clone();
        let toolbar = check::find(&window, "toolbar");
        let side = check::find(&window, "side");
        check::pane(
            &window,
            &[
                &check::find(&window, "chart"),
                &check::find(&window, "columns"),
            ],
            &[&toolbar, &side],
            &palette.surface,
        );
        let seen = check::inks(&window);
        for word in ["Activity", "Processor", "Force quit…", "Memory"] {
            assert!(seen.contains(&word.to_owned()), "{word}: {seen:?}");
        }
    }
}
