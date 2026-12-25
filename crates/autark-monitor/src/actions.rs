//! The toolbar's Quit, Force quit…, Details and ⋯, the row's menu, the questions they ask, and when each is off.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use autark_common::stats::{App, Snapshot};
use gtk::prelude::*;
use gtk::{gdk, glib, pango};

use crate::force_quit::{Failure, System, kill_in, kill_process_in, pids_now, quittable};
use crate::quit_apps::{Which, ask, asked, latest, quit};
use crate::stats::model::{self, Off, Pick};
use crate::window::{View, app_icon, lists_apps, picked_app};

/// How many apps a question names before "and {n} more".
const NAMED: usize = 4;

/// What the window lends the actions.
pub struct Host {
    pub app: gtk::Application,
    /// The window a question hangs on, while it is open.
    pub window: Box<dyn Fn() -> Option<gtk::Window>>,
    /// The apps of the latest reading.
    pub apps: Rc<dyn Fn() -> Vec<App>>,
    /// Whether an app has been busy for long.
    pub flagged: Rc<dyn Fn(&str) -> bool>,
    /// Opens Details of the picked app, or closes it.
    pub details: Box<dyn Fn()>,
    /// Whether the figures are old or missing: nothing is to be ended then.
    pub figures_old: Rc<dyn Fn() -> bool>,
    /// Shows the latest again.
    pub changed: Rc<dyn Fn()>,
}

/// What of that a question or a small window needs after the click that opened it.
#[derive(Clone)]
pub(crate) struct Lent {
    pub app: gtk::Application,
    pub apps: Rc<dyn Fn() -> Vec<App>>,
    pub figures_old: Rc<dyn Fn() -> bool>,
    pub changed: Rc<dyn Fn()>,
}

impl Host {
    fn lent(&self) -> Lent {
        Lent {
            app: self.app.clone(),
            apps: self.apps.clone(),
            figures_old: self.figures_old.clone(),
            changed: self.changed.clone(),
        }
    }
}

/// Which buttons there are, which of them are on, and why Quit and Force quit are off.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sensitivity {
    /// Whether the page lists apps: where it doesn't, only ⋯ is there.
    pub listed: bool,
    pub quit: bool,
    pub force_quit: bool,
    pub details: bool,
    pub menu: bool,
    pub tip: Option<&'static str>,
}

/// Why Quit and Force quit are off for `pick`, or that they are not; `None` when there is no such row.
fn offered(snapshot: &Snapshot, pick: &Pick) -> Option<Option<Off>> {
    if *pick == Pick::Background {
        return Some(Some(Off::Group));
    }
    let rows = model::rows(snapshot);
    let processes = || rows.iter().flat_map(|row| &row.children);
    rows.iter()
        .chain(processes())
        .find(|row| row.pick == *pick)
        // A part of the desktop has no row of its own: its processes are under Background.
        .or_else(|| {
            processes().find(|row| {
                matches!((pick, &row.pick), (Pick::App(id), Pick::Process { app, .. }) if app == id)
            })
        })
        .map(|row| row.off)
}

pub fn sensitivity(view: &View) -> Sensitivity {
    let listed = lists_apps(view.page);
    let pick = view.pick.filter(|_| listed);
    let app = view
        .snapshot
        .zip(pick.and_then(picked_app))
        .and_then(|(snapshot, id)| snapshot.apps.iter().find(|app| app.id == id));
    let current = view.snapshot.is_some() && !view.stale;
    let off = view
        .snapshot
        .zip(pick)
        .and_then(|(snapshot, pick)| offered(snapshot, pick));
    let on = current && off == Some(None);
    let why = match off {
        None => Some("Select an app first"),
        Some(None) => None,
        Some(Some(Off::OwnPart)) => Some("Part of Autark, so it can't be quit here"),
        Some(Some(Off::Outside)) => Some("Started outside the launcher, so it can't be quit here"),
        Some(Some(Off::Group)) => Some("Open the group to quit one thing in it"),
    };
    Sensitivity {
        listed,
        // One process is force quit or left: only an app is asked to quit.
        quit: on && matches!(pick, Some(Pick::App(_))),
        force_quit: on,
        // Old figures can still be read. Held down, it is the way back to the list, even from an app that has quit.
        details: view.details || app.is_some(),
        menu: current,
        // With old figures or none, the sheet already says why nothing can be ended.
        tip: why.filter(|_| current),
    }
}

/// The force-quit window, with the picked app's row selected.
pub fn open_force_quit(host: &Host, pick: Option<&Pick>) {
    let window = (host.window)();
    let flagged = host.flagged.clone();
    crate::force_quit::dialog(
        &host.lent(),
        window.as_ref(),
        move |id| flagged(id),
        pick.and_then(picked_app),
    );
}

/// The Quit apps window.
pub fn open_quit_apps(host: &Host) {
    let window = (host.window)();
    crate::quit_apps::dialog(&host.lent(), window.as_ref());
}

/// What the window says when something could not be done to `name`.
pub(crate) fn say(verb: &str, name: &str, failure: &Failure) -> String {
    match failure {
        Failure::Gone => format!("{name} has already quit"),
        Failure::Failed(why) => {
            eprintln!("monitor: {verb} {name}: {why}");
            format!("Couldn't {verb} {name}")
        }
    }
}

/// A line in a small window for what went wrong there, hidden until something does.
pub(crate) fn error_line() -> gtk::Label {
    let line = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .visible(false)
        .build();
    line.add_css_class("error");
    line
}

pub(crate) fn show_error(line: &gtk::Label, text: Option<&str>) {
    line.set_label(text.unwrap_or_default());
    line.set_visible(text.is_some());
}

pub(crate) fn close_on_escape(window: &gtk::Window) {
    let keys = gtk::EventControllerKey::new();
    let weak = window.downgrade();
    keys.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape
            && let Some(window) = weak.upgrade()
        {
            window.close();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    window.add_controller(keys);
}

/// What says yes to a question, whether it ends something at once (red) or asks it politely (green), and what it does.
pub(crate) struct Yes {
    pub label: String,
    pub destructive: bool,
    pub act: Box<dyn Fn()>,
}

/// A question before something is ended; with no `yes`, only something to read.
pub(crate) struct Question {
    pub title: String,
    pub body: Option<String>,
    /// The apps it is about, listed under the words.
    pub apps: Vec<App>,
    pub yes: Option<Yes>,
}

/// Shows the question. It is a window built by hand, since GTK's own alert can't make one button red; it has the alert's
/// classes, so the shared sheet's rules for a question's buttons hold. Cancel has the keyboard when it opens, and the
/// button that says yes is off while the figures are old.
pub(crate) fn question(lent: &Lent, parent: Option<&gtk::Window>, asked: Question) -> gtk::Window {
    let window = gtk::Window::builder()
        .application(&lent.app)
        .title(&asked.title)
        .default_width(380)
        .resizable(false)
        .modal(parent.is_some())
        .destroy_with_parent(true)
        .build();
    window.set_transient_for(parent);
    for class in ["dialog", "message", "activity-question"] {
        window.add_css_class(class);
    }
    autark_common::app::adopt(&window);
    window.set_titlebar(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));

    let words = gtk::Box::new(gtk::Orientation::Vertical, 8);
    words.add_css_class("message-area");
    let line = |text: &str, class: &str| {
        let label = gtk::Label::builder()
            .label(text)
            .xalign(0.0)
            .wrap(true)
            .max_width_chars(44)
            .build();
        label.add_css_class(class);
        words.append(&label);
    };
    line(&asked.title, "title");
    if let Some(body) = &asked.body {
        line(body, "body");
    }
    if !asked.apps.is_empty() {
        let list = gtk::Box::new(gtk::Orientation::Vertical, 6);
        list.add_css_class("named");
        for app in asked.apps.iter().take(NAMED) {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            row.append(&app_icon(app, 20));
            let name = gtk::Label::builder()
                .label(&app.name)
                .xalign(0.0)
                .ellipsize(pango::EllipsizeMode::End)
                .build();
            row.append(&name);
            list.append(&row);
        }
        if asked.apps.len() > NAMED {
            let more = gtk::Label::builder()
                .label(format!("and {} more", asked.apps.len() - NAMED))
                .xalign(0.0)
                .build();
            more.add_css_class("more");
            list.append(&more);
        }
        words.append(&list);
    }

    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.add_css_class("dialog-action-area");
    buttons.set_halign(gtk::Align::End);
    let cancel = gtk::Button::with_label(if asked.yes.is_some() {
        "Cancel"
    } else {
        "Done"
    });
    let weak = window.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(window) = weak.upgrade() {
            window.close();
        }
    });
    buttons.append(&cancel);
    if let Some(yes) = asked.yes {
        let confirm = gtk::Button::with_label(&yes.label);
        confirm.add_css_class(if yes.destructive {
            "destructive-action"
        } else {
            "suggested-action"
        });
        confirm.set_sensitive(!(lent.figures_old)());
        let (weak, old, act) = (window.downgrade(), lent.figures_old.clone(), yes.act);
        confirm.connect_clicked(move |_| {
            if let Some(window) = weak.upgrade() {
                window.close();
            }
            if !old() {
                act();
            }
        });
        buttons.append(&confirm);
        let (weak, old, confirm) = (window.downgrade(), lent.figures_old.clone(), confirm);
        glib::timeout_add_local(Duration::from_millis(500), move || {
            if !weak.upgrade().is_some_and(|window| window.is_visible()) {
                return glib::ControlFlow::Break;
            }
            confirm.set_sensitive(!old());
            glib::ControlFlow::Continue
        });
    }

    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&gtk::WindowHandle::builder().child(&words).build());
    content.append(&buttons);
    window.set_child(Some(&content));
    close_on_escape(&window);
    window.present();
    gtk::prelude::GtkWindowExt::set_focus(&window, Some(&cancel));
    window
}

/// Says what could not be done, in a window over `parent`.
fn tell(lent: &Lent, parent: Option<&gtk::Window>, title: String) {
    question(
        lent,
        parent,
        Question {
            title,
            body: None,
            apps: Vec::new(),
            yes: None,
        },
    );
}

/// Says the first of what could not be quit. Of several apps, one that has quit on its own is what was wanted.
fn report(
    lent: &Lent,
    parent: Option<&gtk::Window>,
    named: usize,
    failures: Vec<(String, Failure)>,
) {
    let first = failures
        .iter()
        .find(|(_, failure)| named == 1 || *failure != Failure::Gone);
    if let Some((name, failure)) = first {
        tell(lent, parent, say("quit", name, failure));
    }
    (lent.changed)();
}

/// What a picked row was called when it was clicked on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Called {
    /// The app's name.
    app: String,
    /// The row's own: a process row's process, else the app again.
    row: String,
}

/// What `pick` is called now; none when its row is not there.
fn called(apps: &[App], pick: &Pick) -> Option<Called> {
    let app = apps
        .iter()
        .find(|app| Some(app.id.as_str()) == picked_app(pick))?;
    let row = match pick {
        Pick::Process { pid, start, .. } => app
            .processes
            .iter()
            .find(|process| process.pid == *pid && process.start == *start)?
            .name
            .clone(),
        _ => app.name.clone(),
    };
    Some(Called {
        app: app.name.clone(),
        row,
    })
}

/// Quit: the picked app is asked to quit at once.
fn quit_now(lent: &Lent, parent: Option<&gtk::Window>, pick: &Pick, called: &Called) {
    let Pick::App(id) = pick else { return };
    if (lent.figures_old)() {
        return;
    }
    let apps: Vec<App> = quittable(&(lent.apps)())
        .into_iter()
        .filter(|app| app.id == *id)
        .collect();
    if apps.is_empty() {
        // The row left while its menu was open.
        tell(lent, parent, say("quit", &called.app, &Failure::Gone));
        return;
    }
    let failures = quit(&System::real(), &apps);
    report(lent, parent, apps.len(), failures);
}

/// "Quit all…" and "Quit all but frontmost…": asks, and quits the apps it named.
pub(crate) fn ask_quit_all(lent: &Lent, parent: Option<&gtk::Window>, which: &Which) {
    if (lent.figures_old)() {
        return;
    }
    let apps = quittable(&(lent.apps)());
    let Some(named) = ask(&System::real(), &apps, which) else {
        return;
    };
    let (again, over) = (lent.clone(), parent.cloned());
    let apps = named.apps.clone();
    question(
        lent,
        parent,
        Question {
            title: named.title,
            body: Some(
                "Apps with windows can ask you to save first. Apps without one are told to stop straight away. Autark itself keeps running."
                    .to_owned(),
            ),
            apps: named.apps,
            yes: Some(Yes {
                label: named.confirm,
                destructive: false,
                act: Box::new(move || {
                    let running = quittable(&(again.apps)());
                    let apps: Vec<App> = apps.iter().map(|app| latest(&running, app)).collect();
                    let failures = quit(&System::real(), &apps);
                    report(&again, over.as_ref(), apps.len(), failures);
                }),
            }),
        },
    );
}

/// What the question says before a whole app is force quit.
fn force_quit_body(system: &System, app: &App) -> String {
    // Counted now, from what the kill reads: the row's list leaves out the processes of the cgroups below its own.
    match pids_now(system, &app.cgroups).len() {
        0 | 1 => "Unsaved changes will be lost.".to_owned(),
        n => format!("All {n} of its processes end at once. Unsaved changes will be lost."),
    }
}

/// "Force quit…" on a row: an app, or one process of it.
fn ask_force_quit(lent: &Lent, parent: Option<&gtk::Window>, pick: &Pick, called: &Called) {
    if (lent.figures_old)() {
        return;
    }
    let Some(id) = picked_app(pick) else { return };
    // The row may have left while its menu was open.
    let gone = |name: &str| tell(lent, parent, say("force quit", name, &Failure::Gone));
    let apps = quittable(&(lent.apps)());
    let Some(app) = apps.into_iter().find(|app| app.id == id) else {
        gone(&called.app);
        return;
    };
    let (title, body, name) = match pick {
        Pick::Process { pid, start, .. } => {
            let Some(process) = app
                .processes
                .iter()
                .find(|process| process.pid == *pid && process.start == *start)
            else {
                gone(&called.row);
                return;
            };
            (
                format!("Force quit the process {}?", process.name),
                format!(
                    "{} may stop working. Unsaved changes can be lost.",
                    app.name
                ),
                process.name.clone(),
            )
        }
        _ => (
            format!("Force quit {}?", app.name),
            force_quit_body(&System::real(), &app),
            app.name.clone(),
        ),
    };
    let (again, over, pick) = (lent.clone(), parent.cloned(), pick.clone());
    question(
        lent,
        parent,
        Question {
            title,
            body: Some(body),
            apps: Vec::new(),
            yes: Some(Yes {
                label: "Force quit".to_owned(),
                destructive: true,
                act: Box::new(move || {
                    let system = System::real();
                    let app = latest(&quittable(&(again.apps)()), &app);
                    let done = match pick {
                        Pick::Process { pid, start, .. } => {
                            kill_process_in(&system, &app.cgroups, pid, start)
                        }
                        _ => kill_in(&system, &app.cgroups),
                    };
                    if let Err(failure) = done {
                        tell(&again, over.as_ref(), say("force quit", &name, &failure));
                    }
                    (again.changed)();
                }),
            }),
        },
    );
}

/// A menu's line: what it says, whether it is on, why not, and what it does.
struct Item {
    label: &'static str,
    on: bool,
    tip: Option<&'static str>,
    act: Box<dyn Fn()>,
}

/// Shows a menu of these under `at`, a place on `over`.
fn menu(over: &gtk::Box, at: gdk::Rectangle, align: gtk::Align, items: Vec<Item>) {
    let lines = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let popover = gtk::Popover::builder()
        .child(&lines)
        .has_arrow(false)
        .halign(align)
        .build();
    popover.add_css_class("activity-menu");
    for item in items {
        let label = gtk::Label::builder().label(item.label).xalign(0.0).build();
        let button = gtk::Button::builder().child(&label).build();
        button.add_css_class("flat");
        button.set_sensitive(item.on);
        button.set_tooltip_text(item.tip);
        let (act, popover) = (item.act, popover.downgrade());
        button.connect_clicked(move |_| {
            if let Some(popover) = popover.upgrade() {
                popover.popdown();
            }
            act();
        });
        lines.append(&button);
    }
    popover.set_parent(over);
    popover.set_pointing_to(Some(&at));
    popover.connect_closed(|popover| {
        let popover = popover.clone();
        // Not while its own button is still being told of the click.
        glib::idle_add_local_once(move || popover.unparent());
    });
    popover.popup();
}

pub struct Actions {
    root: gtk::Box,
    quit: gtk::Button,
    force_quit: gtk::Button,
    details: gtk::Button,
    more: gtk::Button,
    host: Rc<Host>,
    /// The picked row, and what it was called while it was there.
    pick: Rc<RefCell<Option<(Pick, Called)>>>,
    on: RefCell<Sensitivity>,
}

impl Actions {
    pub fn new(host: Host) -> Self {
        let host = Rc::new(host);
        let quit = gtk::Button::with_label("Quit");
        let force_quit = gtk::Button::with_label("Force quit…");
        let details = gtk::Button::with_label("Details");
        let more = gtk::Button::from_icon_name("view-more-horizontal-symbolic");
        more.set_tooltip_text(Some("More"));
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        root.set_valign(gtk::Align::Center);
        // Linen styles these buttons, and not the window's own beside them.
        root.add_css_class("actions");
        for button in [&quit, &force_quit, &details, &more] {
            root.append(button);
        }
        let pick: Rc<RefCell<Option<(Pick, Called)>>> = Rc::default();
        let act = |button: &gtk::Button, act: fn(&Lent, Option<&gtk::Window>, &Pick, &Called)| {
            let (lent, picked) = (host.clone(), pick.clone());
            button.connect_clicked(move |_| {
                let picked = picked.borrow().clone();
                if let Some((pick, was)) = picked {
                    act(&lent.lent(), (lent.window)().as_ref(), &pick, &was);
                }
            });
        };
        act(&quit, quit_now);
        act(&force_quit, ask_force_quit);
        let lent = host.clone();
        details.connect_clicked(move |_| (lent.details)());
        let (lent, over) = (host.clone(), root.downgrade());
        more.connect_clicked(move |more| {
            let Some(over) = over.upgrade() else { return };
            let Some(bounds) = more.compute_bounds(&over) else {
                return;
            };
            let at = gdk::Rectangle::new(
                bounds.x() as i32,
                bounds.y() as i32,
                bounds.width() as i32,
                bounds.height() as i32,
            );
            let item = |label, which: Which| {
                let host = lent.clone();
                Item {
                    label,
                    on: true,
                    tip: None,
                    act: Box::new(move || {
                        ask_quit_all(&host.lent(), (host.window)().as_ref(), &which);
                    }),
                }
            };
            menu(
                &over,
                at,
                gtk::Align::End,
                vec![
                    item("Quit all…", Which::All),
                    item("Quit all but frontmost…", Which::AllButFrontmost),
                ],
            );
        });
        Self {
            root,
            quit,
            force_quit,
            details,
            more,
            host,
            pick,
            on: RefCell::default(),
        }
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    pub fn update(&self, view: &View) {
        let kept = self
            .pick
            .borrow()
            .as_ref()
            .filter(|(pick, _)| Some(pick) == view.pick)
            .map(|(_, was)| was.clone());
        let picked = view.pick.map(|pick| {
            let now = view
                .snapshot
                .and_then(|snapshot| called(&snapshot.apps, pick));
            (pick.clone(), now.or(kept).unwrap_or_default())
        });
        self.pick.replace(picked);
        let on = sensitivity(view);
        self.on.replace(on);
        for (button, sensitive) in [
            (&self.quit, on.quit),
            (&self.force_quit, on.force_quit),
            (&self.details, on.details),
        ] {
            button.set_visible(on.listed);
            button.set_sensitive(sensitive);
        }
        for button in [&self.quit, &self.force_quit] {
            button.set_tooltip_text(on.tip);
        }
        self.more.set_sensitive(on.menu);
        // Held down while Details has the sheet.
        if view.details {
            self.details.add_css_class("held");
        } else {
            self.details.remove_css_class("held");
        }
    }

    /// A row's menu, at `x`, `y` on `widget`: what the toolbar offers for the row, which is picked by now.
    pub fn context(&self, pick: &Pick, widget: &gtk::Widget, x: f64, y: f64) {
        let on = *self.on.borrow();
        let point = gtk::graphene::Point::new(x as f32, y as f32);
        let Some(point) = widget.compute_point(&self.root, &point) else {
            return;
        };
        // Read as the menu opens: the row may leave while it is up.
        let was = called(&(self.host.apps)(), pick).unwrap_or_default();
        let item = |label, sensitive, act: fn(&Lent, Option<&gtk::Window>, &Pick, &Called)| {
            let (host, pick, was) = (self.host.clone(), pick.clone(), was.clone());
            Item {
                label,
                on: sensitive,
                tip: on.tip.filter(|_| !sensitive),
                act: Box::new(move || act(&host.lent(), (host.window)().as_ref(), &pick, &was)),
            }
        };
        let host = self.host.clone();
        menu(
            &self.root,
            gdk::Rectangle::new(point.x() as i32, point.y() as i32, 1, 1),
            gtk::Align::Start,
            vec![
                item("Quit", on.quit, quit_now),
                item("Force quit…", on.force_quit, ask_force_quit),
                Item {
                    label: "Details",
                    on: on.details,
                    tip: None,
                    act: Box::new(move || (host.details)()),
                },
            ],
        );
    }

    /// The apps that were asked to quit, and when.
    pub fn quitting(&self) -> HashMap<String, Instant> {
        asked(&(self.host.apps)())
    }
}

#[cfg(test)]
mod tests {
    use autark_common::stats::Process;

    use super::*;
    use crate::stats::Event;
    use crate::stats::model::Page;
    use crate::window::State;

    const LAUNCHED: &str =
        "user.slice/user-1000.slice/user@1000.service/app.slice/app-autark-kiln-0a1b2c3d.scope";
    /// A part of the desktop, which is never force quit.
    const PART: &str =
        "user.slice/user-1000.slice/user@1000.service/session.slice/autark-bar.service";
    /// A program of the login session with a desktop file: listed, and started outside the launcher.
    const OUTSIDE: &str = "user.slice/user-1000.slice/session-1.scope#2042";

    fn live() -> State {
        let mut state = State::default();
        let app = |id: &str, name: &str, pid: u32| App {
            id: id.into(),
            name: name.into(),
            cgroups: vec![id.into()],
            processes: vec![Process {
                pid,
                name: name.to_lowercase(),
                start: 1,
                ..Process::default()
            }],
            ..App::default()
        };
        let session = App {
            cgroups: Vec::new(),
            desktop_id: Some("tmux.desktop".into()),
            ..app(OUTSIDE, "tmux", 9_000_003)
        };
        state.receive(Event::Snapshot(Box::new(Snapshot {
            apps: vec![
                app(LAUNCHED, "Kiln", 9_000_001),
                app(PART, "Menu bar", 9_000_002),
                session,
            ],
            ..Snapshot::default()
        })));
        state
    }

    fn pick(state: &mut State, id: &str) {
        state.picked = Some(Pick::App(id.into()));
    }

    /// Quit, Force quit…, Details and ⋯.
    fn on(state: &State) -> [bool; 4] {
        let on = sensitivity(&View::of(state));
        [on.quit, on.force_quit, on.details, on.menu]
    }

    #[test]
    fn with_no_figures_every_button_is_off() {
        let mut state = State::default();
        pick(&mut state, LAUNCHED);
        assert_eq!(on(&state), [false; 4]);
        state.receive(Event::Unavailable("no service".into()));
        assert_eq!(on(&state), [false; 4]);
    }

    #[test]
    fn a_picked_app_can_be_quit_force_quit_and_read() {
        let mut state = live();
        assert_eq!(on(&state), [false, false, false, true]);
        pick(&mut state, LAUNCHED);
        assert_eq!(on(&state), [true, true, true, true]);
    }

    fn process(app: &str, pid: u32) -> Option<Pick> {
        Some(Pick::Process {
            app: app.into(),
            pid,
            start: 1,
        })
    }

    #[test]
    fn quit_and_force_quit_are_only_for_what_was_launched() {
        let mut state = live();
        for id in [PART, OUTSIDE] {
            pick(&mut state, id);
            assert_eq!(on(&state), [false, false, true, true], "{id}");
        }
        pick(&mut state, "gone");
        assert_eq!(on(&state), [false, false, false, true]);
        state.picked = Some(Pick::Background);
        assert_eq!(on(&state), [false, false, false, true]);
        // One process of an app can be force quit, not quit; one of Background's can't.
        state.picked = process(LAUNCHED, 9_000_001);
        assert_eq!(on(&state), [false, true, true, true]);
        state.picked = process(PART, 9_000_002);
        assert_eq!(on(&state), [false, false, true, true]);
        // A process that has ended, or whose pid another has.
        state.picked = process(LAUNCHED, 9_000_009);
        assert_eq!(on(&state), [false, false, true, true]);
    }

    #[test]
    fn what_is_off_says_why() {
        let tip = |state: &State| sensitivity(&View::of(state)).tip;
        let mut state = live();
        assert_eq!(tip(&state), Some("Select an app first"));
        pick(&mut state, LAUNCHED);
        assert_eq!(tip(&state), None);
        pick(&mut state, PART);
        assert_eq!(
            tip(&state),
            Some("Part of Autark, so it can't be quit here")
        );
        pick(&mut state, OUTSIDE);
        assert_eq!(
            tip(&state),
            Some("Started outside the launcher, so it can't be quit here")
        );
        state.picked = Some(Pick::Background);
        assert_eq!(tip(&state), Some("Open the group to quit one thing in it"));
        state.picked = process(PART, 9_000_002);
        assert_eq!(
            tip(&state),
            Some("Part of Autark, so it can't be quit here")
        );
    }

    #[test]
    fn what_could_not_be_done_is_said_by_name() {
        assert_eq!(
            say("force quit", "Kiln", &Failure::Gone),
            "Kiln has already quit"
        );
        assert_eq!(
            say("force quit", "Kiln", &Failure::Failed("no".into())),
            "Couldn't force quit Kiln"
        );
    }

    #[test]
    fn on_old_figures_only_details_stays_on() {
        let mut state = live();
        pick(&mut state, LAUNCHED);
        state.receive(Event::Unavailable("it stopped".into()));
        assert_eq!(on(&state), [false, false, true, false]);
    }

    #[test]
    fn the_held_details_button_stays_on_when_the_open_app_quits() {
        let mut state = live();
        pick(&mut state, "gone");
        state.details = true;
        // It is the way back to the list.
        assert_eq!(on(&state), [false, false, true, true]);
        state.details = false;
        assert_eq!(on(&state), [false, false, false, true]);
    }

    #[test]
    fn where_no_apps_are_listed_their_buttons_are_left_out() {
        let mut state = live();
        for (page, listed) in [
            (Page::Processor, true),
            (Page::Memory, true),
            (Page::Network, false),
            (Page::Ports, false),
        ] {
            state.show_page(page);
            assert_eq!(sensitivity(&View::of(&state)).listed, listed, "{page:?}");
        }
        pick(&mut state, LAUNCHED);
        assert_eq!(on(&state), [false, false, false, true]);
    }

    fn find(widget: &gtk::Widget, label: &str) -> Option<gtk::Button> {
        if let Some(button) = widget.downcast_ref::<gtk::Button>()
            && button.label().as_deref() == Some(label)
        {
            return Some(button.clone());
        }
        let mut child = widget.first_child();
        while let Some(next) = child {
            if let Some(found) = find(&next, label) {
                return Some(found);
            }
            child = next.next_sibling();
        }
        None
    }

    fn spin(milliseconds: u64) {
        let context = glib::MainContext::default();
        let until = Instant::now() + Duration::from_millis(milliseconds);
        while Instant::now() < until {
            context.iteration(false);
        }
    }

    #[test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn a_question_opens_on_cancel_and_cannot_say_yes_on_old_figures() {
        gtk::init().expect("a display");
        let app = gtk::Application::new(None::<&str>, Default::default());
        app.register(None::<&gtk::gio::Cancellable>)
            .expect("an application with no ID registers without a bus");
        let old = Rc::new(std::cell::Cell::new(false));
        let yes = Rc::new(std::cell::Cell::new(0));
        let lent = Lent {
            app: app.clone(),
            apps: Rc::new(Vec::new),
            figures_old: {
                let old = old.clone();
                Rc::new(move || old.get())
            },
            changed: Rc::new(|| {}),
        };
        let count = yes.clone();
        let window = question(
            &lent,
            None,
            Question {
                title: "Force quit Kiln?".into(),
                body: None,
                apps: Vec::new(),
                yes: Some(Yes {
                    label: "Force quit".into(),
                    destructive: true,
                    act: Box::new(move || count.set(count.get() + 1)),
                }),
            },
        );
        spin(300);
        let cancel = find(window.upcast_ref(), "Cancel").expect("Cancel");
        let confirm = find(window.upcast_ref(), "Force quit").expect("Force quit");
        let focus = gtk::prelude::GtkWindowExt::focus(&window).expect("a focus");
        assert_eq!(focus, cancel.clone().upcast::<gtk::Widget>());
        assert!(window.has_css_class("dialog") && window.has_css_class("message"));
        assert!(confirm.has_css_class("destructive-action"));
        assert!(confirm.is_sensitive());
        // The service stops while the question is open.
        old.set(true);
        spin(800);
        assert!(!confirm.is_sensitive());
        confirm.emit_clicked();
        assert_eq!(yes.get(), 0);
    }

    #[test]
    fn what_a_row_is_called_is_its_apps_name_and_its_own() {
        let apps = [App {
            id: LAUNCHED.into(),
            name: "Kiln".into(),
            processes: vec![Process {
                pid: 9_000_001,
                name: "kiln-worker".into(),
                start: 1,
                ..Process::default()
            }],
            ..App::default()
        }];
        let named = |app: &str, row: &str| {
            Some(Called {
                app: app.into(),
                row: row.into(),
            })
        };
        let of = |pick: Option<Pick>| called(&apps, &pick.expect("a pick"));
        assert_eq!(of(Some(Pick::App(LAUNCHED.into()))), named("Kiln", "Kiln"));
        assert_eq!(
            of(process(LAUNCHED, 9_000_001)),
            named("Kiln", "kiln-worker")
        );
        assert_eq!(of(Some(Pick::App("gone".into()))), None);
    }

    #[test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn a_row_that_left_while_its_menu_was_open_is_said_to_have_quit() {
        gtk::init().expect("a display");
        let app = gtk::Application::new(None::<&str>, Default::default());
        app.register(None::<&gtk::gio::Cancellable>)
            .expect("an application with no ID registers without a bus");
        let running: Rc<RefCell<Vec<App>>> = Rc::default();
        let lent = Lent {
            app: app.clone(),
            apps: {
                let running = running.clone();
                Rc::new(move || running.borrow().clone())
            },
            figures_old: Rc::new(|| false),
            changed: Rc::new(|| {}),
        };
        // What the window that came up says, which is then closed.
        let said = || {
            spin(100);
            let windows = app.windows();
            let titles: Vec<String> = windows
                .iter()
                .filter_map(|window| window.title().map(String::from))
                .collect();
            windows.iter().for_each(|window| window.destroy());
            titles
        };
        let kiln = Pick::App(LAUNCHED.into());
        let worker = process(LAUNCHED, 9_000_001).expect("a pick");
        let named = |row: &str| Called {
            app: "Kiln".into(),
            row: row.into(),
        };
        quit_now(&lent, None, &kiln, &named("Kiln"));
        assert_eq!(said(), ["Kiln has already quit"]);
        ask_force_quit(&lent, None, &kiln, &named("Kiln"));
        assert_eq!(said(), ["Kiln has already quit"]);
        ask_force_quit(&lent, None, &worker, &named("kiln-worker"));
        assert_eq!(said(), ["Kiln has already quit"]);
        // The app is still there, and the process is not.
        running.replace(vec![App {
            id: LAUNCHED.into(),
            cgroups: vec![LAUNCHED.into()],
            name: "Kiln".into(),
            ..App::default()
        }]);
        ask_force_quit(&lent, None, &worker, &named("kiln-worker"));
        assert_eq!(said(), ["kiln-worker has already quit"]);
    }

    #[test]
    fn the_force_quit_question_counts_what_it_would_end() {
        use crate::force_quit::made_up::{Machine, scope};
        let machine = Machine::new("counted");
        let kiln = scope("kiln");
        machine.cgroup(&kiln, &[9_001_801, 9_001_802]);
        machine.cgroup(&format!("{kiln}/worker"), &[9_001_803]);
        // The row has its own cgroup's processes; the one below is a row of its own, and ends too.
        let app = App {
            cgroups: vec![kiln.clone()],
            processes: vec![Process::default(); 2],
            ..App::default()
        };
        let body = || force_quit_body(&machine.system(), &app);
        assert_eq!(
            body(),
            "All 3 of its processes end at once. Unsaved changes will be lost."
        );
        // With one left there is nothing to count.
        machine.cgroup(&kiln, &[9_001_801]);
        machine.cgroup(&format!("{kiln}/worker"), &[]);
        assert_eq!(body(), "Unsaved changes will be lost.");
    }
}
