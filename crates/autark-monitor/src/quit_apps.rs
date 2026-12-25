//! Quit apps: a list of what is running with a Quit for each, and Quit all and Quit all but the frontmost. Quitting is
//! polite: an app with windows is asked to close them (Wayfire's `close-view`, as its close button would), so it can ask
//! about unsaved work; an app with no window is sent SIGTERM, which it can answer. Nothing here sends SIGKILL; an app that
//! stays open after a few seconds is offered Force quit instead.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use autark_common::stats::{App, Process};
use gtk::prelude::*;
use gtk::{glib, pango};

use crate::actions::{Lent, close_on_escape, error_line, say, show_error};
use crate::force_quit::{Failure, Signal, System, kill_in, pids_now, quittable, within};
use crate::wayfire::Window;
use crate::window::{app_icon, patch};

/// How long a quit is waited for before the app is called stuck.
const STUCK_AFTER: Duration = Duration::from_secs(8);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Which {
    One(String),
    All,
    AllButFrontmost,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Ask a window to close.
    Close { window: i64 },
    /// Ask a process to end (SIGTERM): an app with no window to close.
    Terminate { pid: u32 },
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// The apps asked to quit, by id.
    pub apps: Vec<String>,
    pub steps: Vec<Step>,
}

/// The app that owns the frontmost window. Activity's own windows don't count: when Quit all but frontmost is clicked,
/// the dialog is in front, so the app in front is the one that was before it.
pub fn frontmost<'a>(apps: &'a [App], windows: &[Window]) -> Option<&'a App> {
    let me = std::process::id();
    let pid = windows
        .iter()
        .filter(|window| window.pid != me)
        .max_by_key(|window| (window.frontmost, window.last_focus))
        .filter(|window| window.frontmost || window.last_focus > 0)?
        .pid;
    apps.iter()
        .find(|app| app.processes.iter().any(|process| process.pid == pid))
}

/// What to do to quit `which`: each app's windows are closed, and an app with none gets SIGTERM for its processes.
pub fn plan(apps: &[App], windows: &[Window], which: &Which) -> Plan {
    let front = frontmost(apps, windows);
    let mut plan = Plan::default();
    for app in apps {
        let chosen = match which {
            Which::One(id) => &app.id == id,
            Which::All => true,
            Which::AllButFrontmost => !front.is_some_and(|front| same_app(front, app)),
        };
        if !chosen {
            continue;
        }
        plan.apps.push(app.id.clone());
        let own: Vec<&Window> = windows
            .iter()
            .filter(|window| {
                app.processes
                    .iter()
                    .any(|process| process.pid == window.pid)
            })
            .collect();
        if own.is_empty() {
            plan.steps.extend(
                app.processes
                    .iter()
                    .map(|process| Step::Terminate { pid: process.pid }),
            );
        } else {
            plan.steps
                .extend(own.iter().map(|window| Step::Close { window: window.id }));
        }
    }
    plan
}

/// Does the plan, for an app with these cgroups; what could not be done comes back as text. A process or a window that
/// has gone by itself is what was wanted, and no failure.
pub(crate) fn run(system: &System, plan: &Plan, cgroups: &[String]) -> Vec<String> {
    let mut problems = Vec::new();
    for step in &plan.steps {
        let result = match step {
            Step::Close { window } => (system.close)(*window).or_else(|err| {
                // It may have closed with another of the app's. An empty list is Wayfire not answering.
                let open = (system.windows)();
                let gone = !open.is_empty() && !open.iter().any(|other| other.id == *window);
                if gone { Ok(()) } else { Err(err) }
            }),
            Step::Terminate { pid } => match terminate_in(system, *pid, cgroups) {
                Ok(()) | Err(Failure::Gone) => Ok(()),
                Err(Failure::Failed(err)) => Err(err),
            },
        };
        if let Err(err) = result {
            problems.push(format!("{step:?}: {err}"));
        }
    }
    problems
}

/// SIGTERM, to a process that is still in one of the app's cgroups: a pid may have moved or been taken since it was
/// read.
fn terminate_in(system: &System, pid: u32, cgroups: &[String]) -> Result<(), Failure> {
    if !within(&system.proc, pid, cgroups) {
        return Err(Failure::Gone);
    }
    system.signal(Signal::Term, pid).map_err(Failure::Failed)
}

/// The app as the latest reading has it, by its id: it may have more cgroups than when its row or question was made.
/// One the reading no longer has is taken as it was named; its cgroups say whether anything is left.
pub(crate) fn latest(running: &[App], named: &App) -> App {
    running
        .iter()
        .find(|app| app.id == named.id)
        .unwrap_or(named)
        .clone()
}

/// The unit a cgroup is in: the first part below `app.slice` that is not a slice. One unit is one app, whatever cgroups
/// it has made inside itself.
fn unit_of(cgroup: &str) -> Option<&str> {
    let (_, below) = cgroup.split_once("app.slice/")?;
    below.split('/').find(|part| !part.ends_with(".slice"))
}

/// Whether two rows are one app's: the same row, or cgroups of one unit, as one inside another is.
fn same_app(one: &App, other: &App) -> bool {
    one.id == other.id
        || one.cgroups.iter().filter_map(|c| unit_of(c)).any(|unit| {
            other
                .cgroups
                .iter()
                .any(|cgroup| unit_of(cgroup) == Some(unit))
        })
}

/// The apps in the order the window has shown them, a new one last: a row must not move from under the pointer.
fn held(order: &mut Vec<String>, mut apps: Vec<App>) -> Vec<App> {
    for app in &apps {
        if !order.contains(&app.id) {
            order.push(app.id.clone());
        }
    }
    apps.sort_by_key(|app| order.iter().position(|id| *id == app.id));
    apps
}

/// The apps as they are now: each one's processes as its cgroups list them. One with none has quit, and is left out.
pub(crate) fn now(system: &System, apps: &[App]) -> Vec<App> {
    apps.iter()
        .filter_map(|app| {
            let processes: Vec<Process> = pids_now(system, &app.cgroups)
                .into_iter()
                .map(|pid| Process {
                    pid,
                    ..Process::default()
                })
                .collect();
            (!processes.is_empty()).then(|| App {
                processes,
                ..app.clone()
            })
        })
        .collect()
}

/// Asks each of these apps to quit, going by the processes it has now. What comes back is what could not be asked, by
/// the app's name.
pub(crate) fn quit(system: &System, apps: &[App]) -> Vec<(String, Failure)> {
    let mut failures = Vec::new();
    let mut windows = Vec::new();
    for app in apps {
        // Read just before its turn: asking the ones before it takes time.
        let fresh = now(system, std::slice::from_ref(app));
        if fresh.is_empty() {
            failures.push((app.name.clone(), Failure::Gone));
            continue;
        }
        // An empty list after a full one is Wayfire not answering: an app with windows is not to be signalled for that.
        let read = (system.windows)();
        if !read.is_empty() {
            windows = read;
        }
        let plan = plan(&fresh, &windows, &Which::One(app.id.clone()));
        let problems = run(system, &plan, &app.cgroups);
        // Anything that was asked may close it, so it is waited for.
        if problems.len() < plan.steps.len() {
            ASKED.with_borrow_mut(|asked| asked.insert(app.id.clone(), Instant::now()));
        }
        if !problems.is_empty() {
            failures.push((app.name.clone(), Failure::Failed(problems.join("; "))));
        }
    }
    failures
}

/// What a "Quit all" question says, and the apps it is about, as they were when it was asked.
#[derive(Debug)]
pub(crate) struct Ask {
    pub title: String,
    pub confirm: String,
    pub apps: Vec<App>,
}

/// The question before [`Which::All`] or [`Which::AllButFrontmost`] of these; none when there is no app to quit.
pub(crate) fn ask(system: &System, apps: &[App], which: &Which) -> Option<Ask> {
    let mut apps = now(system, apps);
    let mut stays = None;
    if *which == Which::AllButFrontmost
        && let Some(front) = frontmost(&apps, &(system.windows)()).cloned()
    {
        // Every row of the app in front stays, and it is named by its outermost.
        stays = apps
            .iter()
            .filter(|app| same_app(app, &front))
            .min_by_key(|app| app.id.len())
            .cloned();
        apps.retain(|app| !same_app(app, &front));
    }
    let count = apps.len();
    let first = apps.first()?;
    let (title, confirm) = match stays {
        Some(front) => (
            format!("Quit everything but {}?", front.name),
            format!("Quit {count} {}", if count == 1 { "app" } else { "apps" }),
        ),
        None if count == 1 => (format!("Quit {}?", first.name), "Quit all".to_owned()),
        None => (format!("Quit all {count} apps?"), "Quit all".to_owned()),
    };
    Some(Ask {
        title,
        confirm,
        apps,
    })
}

thread_local! {
    /// The apps that were asked to quit, by `App::id`, and when: the list's chips and the Quit apps window read it.
    static ASKED: RefCell<HashMap<String, Instant>> = RefCell::default();
}

/// Who has been asked and is still among `running`; one that is gone is no longer waited for.
pub(crate) fn asked(running: &[App]) -> HashMap<String, Instant> {
    ASKED.with_borrow_mut(|asked| {
        asked.retain(|id, _| running.iter().any(|app| &app.id == id));
        asked.clone()
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Idle,
    Closing,
    /// Asked a while ago and still here.
    Stuck,
}

/// Where an app is in being quit: `asked` is how long ago it was asked, if it was.
pub fn state(asked: Option<Duration>) -> State {
    match asked {
        None => State::Idle,
        Some(since) if since < STUCK_AFTER => State::Closing,
        Some(_) => State::Stuck,
    }
}

/// The Quit apps window. It asks for the apps again every second.
pub(crate) fn dialog(lent: &Lent, parent: Option<&gtk::Window>) {
    let window = gtk::Window::builder()
        .application(&lent.app)
        .title("Quit apps")
        .default_width(460)
        .resizable(false)
        .modal(parent.is_some())
        .build();
    window.set_transient_for(parent);
    window.add_css_class("force-quit");
    window.add_css_class("quit-apps");
    autark_common::app::adopt(&window);
    window.set_titlebar(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));

    let title = gtk::Label::builder().label("Quit apps").xalign(0.0).build();
    title.add_css_class("title");
    let note = gtk::Label::builder()
        .label("Each app is asked to close. One that stays open can be force quit.")
        .xalign(0.0)
        .wrap(true)
        .build();
    note.add_css_class("note");
    let head = gtk::Box::new(gtk::Orientation::Vertical, 4);
    head.add_css_class("head");
    head.append(&title);
    head.append(&note);

    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    list.add_css_class("apps");
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(380)
        .child(&list)
        .build();
    let error = error_line();

    let all = gtk::Button::with_label("Quit all…");
    let others = gtk::Button::with_label("Quit all but frontmost…");
    let done = gtk::Button::with_label("Done");
    done.add_css_class("primary");
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.add_css_class("buttons");
    buttons.append(&all);
    buttons.append(&others);
    done.set_hexpand(true);
    done.set_halign(gtk::Align::End);
    buttons.append(&done);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.add_css_class("app-content");
    content.append(&gtk::WindowHandle::builder().child(&head).build());
    content.append(&scroller);
    content.append(&error);
    content.append(&buttons);
    window.set_child(Some(&content));

    let fill: Rc<dyn Fn()> = {
        let (lent, list, error) = (lent.clone(), list.clone(), error.clone());
        let (all, others) = (all.clone(), others.clone());
        let order: RefCell<Vec<String>> = RefCell::default();
        Rc::new(move || {
            // Built fresh, then patched onto the list: a row that is still there stays, so a click on it isn't lost.
            let fresh = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let apps = (lent.apps)();
            let running = held(&mut order.borrow_mut(), quittable(&apps));
            let asked = asked(&apps);
            let old = (lent.figures_old)();
            for app in &running {
                fresh.append(&quit_row(&lent, app, asked.get(&app.id), old, &error));
            }
            if running.is_empty() {
                let empty = gtk::Label::new(Some(if old {
                    "Reading your apps…"
                } else {
                    "No apps are open"
                }));
                empty.add_css_class("note");
                fresh.append(&empty);
            }
            patch(&list, &fresh);
            all.set_sensitive(!old && !running.is_empty());
            others.set_sensitive(!old && running.len() > 1);
        })
    };
    fill();
    let weak = window.downgrade();
    {
        let fill = fill.clone();
        glib::timeout_add_local(Duration::from_secs(1), move || {
            if !weak.upgrade().is_some_and(|window| window.is_visible()) {
                return glib::ControlFlow::Break;
            }
            fill();
            glib::ControlFlow::Continue
        });
    }

    let w = window.clone();
    done.connect_clicked(move |_| w.close());
    for (button, which) in [(all, Which::All), (others, Which::AllButFrontmost)] {
        let (lent, w) = (lent.clone(), window.downgrade());
        button.connect_clicked(move |_| {
            crate::actions::ask_quit_all(&lent, w.upgrade().as_ref(), &which);
        });
    }
    close_on_escape(&window);
    window.present();
    gtk::prelude::GtkWindowExt::set_focus(&window, Some(&done));
}

/// An app's row: its Quit, or what has become of the one that was asked.
fn quit_row(
    lent: &Lent,
    app: &App,
    asked: Option<&Instant>,
    old: bool,
    error: &gtk::Label,
) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    row.add_css_class("quit-row");
    row.append(&app_icon(app, 24));
    let name = gtk::Label::builder()
        .label(&app.name)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(pango::EllipsizeMode::End)
        .build();
    row.append(&name);
    let state = state(asked.map(Instant::elapsed));
    // Its button does what this state says to this app.
    row.set_widget_name(&format!("quit:{}:{state:?}:{old}", app.id));
    if state != State::Idle {
        let chip = gtk::Label::new(Some(match state {
            State::Stuck => "Still open",
            _ => "Closing…",
        }));
        chip.add_css_class("flag");
        row.append(&chip);
    }
    if state == State::Closing {
        return row;
    }
    let stuck = state == State::Stuck;
    let button = gtk::Button::with_label(if stuck { "Force quit" } else { "Quit" });
    button.set_valign(gtk::Align::Center);
    button.set_sensitive(!old);
    if stuck {
        button.add_css_class("destructive");
    }
    let (lent, named, error) = (lent.clone(), app.clone(), error.clone());
    button.connect_clicked(move |_| {
        if (lent.figures_old)() {
            return;
        }
        // The row stays as it was built; the app may have more cgroups by now.
        let app = latest(&quittable(&(lent.apps)()), &named);
        let system = System::real();
        let failure = if stuck {
            kill_in(&system, &app.cgroups)
                .err()
                .map(|failure| say("force quit", &app.name, &failure))
        } else {
            quit(&system, std::slice::from_ref(&app))
                .first()
                .map(|(name, failure)| say("quit", name, failure))
        };
        show_error(&error, failure.as_deref());
        (lent.changed)();
    });
    row.append(&button);
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str, pids: &[u32]) -> App {
        App {
            id: format!("/app.slice/{id}.scope"),
            name: id.to_owned(),
            processes: pids
                .iter()
                .map(|pid| Process {
                    pid: *pid,
                    ..Process::default()
                })
                .collect(),
            ..App::default()
        }
    }

    fn window(id: i64, pid: u32, frontmost: bool) -> Window {
        Window {
            id,
            pid,
            title: String::new(),
            frontmost,
            last_focus: 0,
        }
    }

    fn apps() -> Vec<App> {
        vec![
            app("firefox", &[100, 101]),
            app("code", &[200]),
            app("syncthing", &[300]),
        ]
    }

    fn windows() -> Vec<Window> {
        vec![
            window(1, 101, false),
            window(2, 100, false),
            window(3, 200, true),
        ]
    }

    #[test]
    fn quitting_one_app_closes_each_of_its_windows_and_nothing_else() {
        let plan = plan(
            &apps(),
            &windows(),
            &Which::One("/app.slice/firefox.scope".into()),
        );
        assert_eq!(plan.apps, ["/app.slice/firefox.scope"]);
        assert_eq!(
            plan.steps,
            [Step::Close { window: 1 }, Step::Close { window: 2 }]
        );
    }

    #[test]
    fn an_app_with_no_window_is_asked_to_end_by_sigterm_for_each_of_its_processes() {
        let plan = plan(
            &apps(),
            &windows(),
            &Which::One("/app.slice/syncthing.scope".into()),
        );
        assert_eq!(plan.steps, [Step::Terminate { pid: 300 }]);
        // And no window at all (no Wayfire) is the same for every app.
        let plan = super::plan(&apps(), &[], &Which::One("/app.slice/firefox.scope".into()));
        assert_eq!(
            plan.steps,
            [Step::Terminate { pid: 100 }, Step::Terminate { pid: 101 }]
        );
    }

    #[test]
    fn quit_all_asks_every_app_and_all_but_frontmost_spares_the_one_in_front() {
        let all = plan(&apps(), &windows(), &Which::All);
        assert_eq!(all.apps.len(), 3);
        let rest = plan(&apps(), &windows(), &Which::AllButFrontmost);
        assert_eq!(
            rest.apps,
            ["/app.slice/firefox.scope", "/app.slice/syncthing.scope"]
        );
        assert!(!rest.steps.contains(&Step::Close { window: 3 }));
    }

    #[test]
    fn all_but_frontmost_spares_the_app_that_was_in_front_of_this_dialog() {
        // The dialog has the keyboard when its button is clicked; code was used before it, firefox before that.
        let mut windows = vec![
            Window {
                last_focus: 10,
                ..window(1, 101, false)
            },
            Window {
                last_focus: 20,
                ..window(3, 200, false)
            },
            Window {
                last_focus: 30,
                ..window(9, std::process::id(), true)
            },
        ];
        let rest = plan(&apps(), &windows, &Which::AllButFrontmost);
        assert_eq!(
            rest.apps,
            ["/app.slice/firefox.scope", "/app.slice/syncthing.scope"]
        );
        // With nothing else focused before it, no app is spared.
        for window in &mut windows[..2] {
            window.last_focus = 0;
        }
        assert_eq!(
            plan(&apps(), &windows, &Which::AllButFrontmost).apps.len(),
            3
        );
    }

    #[test]
    fn with_no_frontmost_window_all_but_frontmost_is_all() {
        let none: Vec<Window> = windows()
            .into_iter()
            .map(|w| Window {
                frontmost: false,
                ..w
            })
            .collect();
        assert_eq!(plan(&apps(), &none, &Which::AllButFrontmost).apps.len(), 3);
        assert!(frontmost(&apps(), &none).is_none());
        assert_eq!(
            frontmost(&apps(), &windows()).map(|a| a.name.as_str()),
            Some("code")
        );
    }

    #[test]
    fn no_step_is_ever_a_kill_and_the_polite_ones_come_before_any_signal() {
        // The plan only has window closes and SIGTERM; an app with windows gets no signal at all.
        let plan = plan(&apps(), &windows(), &Which::All);
        for step in &plan.steps {
            assert!(matches!(step, Step::Close { .. } | Step::Terminate { .. }));
        }
        assert_eq!(
            plan.steps
                .iter()
                .filter(|s| matches!(s, Step::Terminate { .. }))
                .count(),
            1,
            "only the app with no window is sent a signal"
        );
    }

    #[test]
    fn an_app_is_closing_for_a_few_seconds_and_stuck_after() {
        assert_eq!(state(None), State::Idle);
        assert_eq!(state(Some(Duration::from_secs(1))), State::Closing);
        assert_eq!(state(Some(Duration::from_secs(8))), State::Stuck);
    }

    use crate::force_quit::made_up::{Machine, USER, scope};

    /// An app of the reading in this cgroup, with the processes the reading had.
    fn launched(name: &str, pids: &[u32]) -> App {
        App {
            cgroups: vec![scope(name)],
            id: scope(name),
            name: name.to_owned(),
            ..app(name, pids)
        }
    }

    #[test]
    fn only_a_process_that_is_in_a_launched_app_at_the_time_is_ended() {
        let machine = Machine::new("ended");
        let left = [
            format!("{USER}/app.slice/autark-bar.service"),
            format!("{USER}/app.slice/app-autark-autark\\x2dwallpaper-0a1b2c3d.scope"),
            "user.slice/user-1000.slice/session-1.scope".to_owned(),
        ];
        for (pid, cgroup) in (9_000_000..).zip(&left) {
            machine.process(pid, cgroup, 1);
        }
        machine.process(9_000_003, &scope("firefox"), 1);
        let system = machine.system();
        // One with no cgroup to read is left too.
        for pid in [9_000_000, 9_000_001, 9_000_002, 9_100_000] {
            let cgroups = [scope("firefox")];
            assert_eq!(
                terminate_in(&system, pid, &cgroups),
                Err(Failure::Gone),
                "{pid}"
            );
        }
        assert_eq!(
            terminate_in(&system, 9_000_003, &[scope("firefox")]),
            Ok(())
        );
        assert_eq!(*machine.sent.borrow(), [(Signal::Term, 9_000_003)]);
    }

    #[test]
    fn init_and_this_app_are_never_signalled() {
        let machine = Machine::new("init");
        let system = machine.system();
        for pid in [1, std::process::id()] {
            machine.process(pid, &scope("firefox"), 1);
            assert!(
                terminate_in(&system, pid, &[scope("firefox")]).is_err(),
                "{pid}"
            );
        }
        assert_eq!(*machine.sent.borrow(), []);
    }

    /// Invariant 1: what is signalled and whose windows are closed goes by the processes the cgroups hold at the click.
    #[test]
    fn quit_goes_by_the_processes_the_app_has_now() {
        let machine = Machine::new("fresh");
        // The reading had 9000501; since then it moved to another app, and two new processes came.
        let kiln = launched("kiln", &[9_000_501]);
        machine.cgroup(&scope("kiln"), &[9_000_502, 9_000_503]);
        machine.cgroup(&scope("lantern"), &[9_000_501]);
        assert_eq!(quit(&machine.system(), std::slice::from_ref(&kiln)), []);
        assert_eq!(
            *machine.sent.borrow(),
            [(Signal::Term, 9_000_502), (Signal::Term, 9_000_503)]
        );
        machine.sent.borrow_mut().clear();
        // With a window that is one of the new processes', it is closed, and nothing is signalled.
        *machine.windows.borrow_mut() =
            vec![window(7, 9_000_503, false), window(8, 9_000_501, false)];
        assert_eq!(quit(&machine.system(), &[kiln]), []);
        assert_eq!(*machine.closed.borrow(), [7]);
        assert_eq!(*machine.sent.borrow(), []);
    }

    /// Invariant 8.
    #[test]
    fn quit_never_sends_a_kill() {
        let machine = Machine::new("polite");
        machine.cgroup(&scope("kiln"), &[9_000_601, 9_000_602]);
        machine.cgroup(&scope("lantern"), &[9_000_603]);
        let apps = [launched("kiln", &[]), launched("lantern", &[])];
        assert_eq!(quit(&machine.system(), &apps), []);
        assert_eq!(machine.sent.borrow().len(), 3);
        assert!(
            machine
                .sent
                .borrow()
                .iter()
                .all(|(signal, _)| *signal == Signal::Term)
        );
        assert_eq!(machine.killed(&scope("kiln")), None);
    }

    /// Invariant 6.
    #[test]
    fn an_app_that_has_quit_is_said_to_have_and_no_other_is_touched() {
        let machine = Machine::new("quit-gone");
        machine.cgroup(&scope("lantern"), &[9_000_701]);
        assert_eq!(
            quit(&machine.system(), &[launched("kiln", &[9_000_701])]),
            [("kiln".to_owned(), Failure::Gone)]
        );
        assert_eq!(*machine.sent.borrow(), []);
    }

    /// Invariant 7: the question holds the apps it named; one started while it is open is not quit.
    #[test]
    fn quit_all_quits_what_the_question_named_and_nothing_started_since() {
        let machine = Machine::new("frozen");
        machine.cgroup(&scope("kiln"), &[9_000_801]);
        machine.cgroup(&scope("lantern"), &[9_000_802]);
        let apps = [launched("kiln", &[]), launched("lantern", &[])];
        let system = machine.system();
        let question = ask(&system, &apps, &Which::All).expect("a question");
        assert_eq!(
            (question.title.as_str(), question.confirm.as_str()),
            ("Quit all 2 apps?", "Quit all")
        );
        machine.cgroup(&scope("chorus"), &[9_000_803]);
        assert_eq!(quit(&system, &question.apps), []);
        assert_eq!(
            *machine.sent.borrow(),
            [(Signal::Term, 9_000_801), (Signal::Term, 9_000_802)]
        );
    }

    #[test]
    fn the_questions_name_the_one_app_or_the_one_that_stays() {
        let machine = Machine::new("questions");
        machine.cgroup(&scope("kiln"), &[9_000_901]);
        machine.cgroup(&scope("lantern"), &[9_000_902]);
        machine.cgroup(&scope("chorus"), &[9_000_903]);
        let apps = [
            launched("kiln", &[]),
            launched("lantern", &[]),
            launched("chorus", &[]),
        ];
        let words = |apps: &[App], which| {
            ask(&machine.system(), apps, &which).map(|q| {
                let names: Vec<String> = q.apps.into_iter().map(|app| app.name).collect();
                (q.title, q.confirm, names.join(" "))
            })
        };
        let said = |title: &str, confirm: &str, names: &str| {
            Some((title.to_owned(), confirm.to_owned(), names.to_owned()))
        };
        assert_eq!(
            words(&apps[..1], Which::All),
            said("Quit kiln?", "Quit all", "kiln")
        );
        *machine.windows.borrow_mut() = vec![window(1, 9_000_902, true)];
        assert_eq!(
            words(&apps, Which::AllButFrontmost),
            said("Quit everything but lantern?", "Quit 2 apps", "kiln chorus")
        );
        assert_eq!(
            words(&apps[..2], Which::AllButFrontmost),
            said("Quit everything but lantern?", "Quit 1 app", "kiln")
        );
        // Only the one in front: nothing to ask.
        assert_eq!(words(&apps[1..2], Which::AllButFrontmost), None);
        // With no window in front, it is Quit all.
        machine.windows.borrow_mut().clear();
        assert_eq!(
            words(&apps[..2], Which::AllButFrontmost),
            said("Quit all 2 apps?", "Quit all", "kiln lantern")
        );
        assert_eq!(words(&[launched("gone", &[])], Which::All), None);
    }

    #[test]
    fn who_was_asked_is_remembered_until_the_app_is_gone() {
        let machine = Machine::new("asked");
        machine.cgroup(&scope("kiln"), &[9_001_001]);
        let kiln = launched("kiln", &[]);
        quit(&machine.system(), std::slice::from_ref(&kiln));
        assert!(asked(std::slice::from_ref(&kiln)).contains_key(&kiln.id));
        assert!(asked(&[]).is_empty());
        assert!(asked(std::slice::from_ref(&kiln)).is_empty());
    }

    fn names(apps: &[App]) -> Vec<&str> {
        apps.iter().map(|app| app.name.as_str()).collect()
    }

    /// An app with cgroups inside its own, each a row of the list, and another app.
    fn nested(machine: &Machine) -> Vec<App> {
        let kiln = scope("kiln");
        let rows = [
            ("kiln", kiln.clone(), 9_001_101),
            ("helper", format!("{kiln}/helper"), 9_001_102),
            ("other", format!("{kiln}/other"), 9_001_103),
            ("lantern", scope("lantern"), 9_001_104),
        ];
        rows.into_iter()
            .map(|(name, cgroup, pid)| {
                machine.cgroup(&cgroup, &[pid]);
                App {
                    id: cgroup.clone(),
                    cgroups: vec![cgroup],
                    name: name.to_owned(),
                    ..App::default()
                }
            })
            .collect()
    }

    #[test]
    fn all_but_frontmost_leaves_every_row_of_the_app_in_front() {
        // In front is the app's own row, or one inside it; with the rows in either order.
        for front in [9_001_101, 9_001_102] {
            for reversed in [false, true] {
                let machine = Machine::new("nested");
                let mut apps = nested(&machine);
                if reversed {
                    apps.reverse();
                }
                *machine.windows.borrow_mut() = vec![window(1, front, true)];
                let system = machine.system();
                let question = ask(&system, &apps, &Which::AllButFrontmost).expect("a question");
                assert_eq!(names(&question.apps), ["lantern"], "{front} {reversed}");
                assert_eq!(quit(&system, &question.apps), []);
                assert_eq!(*machine.sent.borrow(), [(Signal::Term, 9_001_104)]);
                assert!(machine.closed.borrow().is_empty());
                let plan = plan(
                    &now(&system, &apps),
                    &machine.windows.borrow(),
                    &Which::AllButFrontmost,
                );
                assert_eq!(plan.steps, [Step::Terminate { pid: 9_001_104 }]);
            }
        }
    }

    #[test]
    fn a_process_that_ended_while_being_asked_is_no_failure() {
        let machine = Machine::new("ended-meanwhile");
        machine.cgroup(&scope("kiln"), &[9_001_201, 9_001_202]);
        std::fs::remove_dir_all(machine.root.join("proc/9001202")).unwrap();
        let kiln = launched("kiln", &[]);
        assert_eq!(quit(&machine.system(), std::slice::from_ref(&kiln)), []);
        assert_eq!(*machine.sent.borrow(), [(Signal::Term, 9_001_201)]);
        assert!(asked(std::slice::from_ref(&kiln)).contains_key(&kiln.id));
    }

    #[test]
    fn an_app_only_partly_asked_is_still_remembered_as_asked() {
        let machine = Machine::new("partly");
        machine.cgroup(&scope("kiln"), &[9_001_301, 9_001_302]);
        let mut system = machine.system();
        system.send = Box::new(|_, pid| match pid {
            9_001_302 => Err("not permitted".to_owned()),
            _ => Ok(()),
        });
        let kiln = launched("kiln", &[]);
        let failures = quit(&system, std::slice::from_ref(&kiln));
        assert!(
            matches!(failures[..], [(_, Failure::Failed(_))]),
            "{failures:?}"
        );
        assert!(asked(std::slice::from_ref(&kiln)).contains_key(&kiln.id));
    }

    #[test]
    fn a_window_that_went_with_an_earlier_one_is_no_failure() {
        let machine = Machine::new("window-went");
        machine.cgroup(&scope("kiln"), &[9_001_401]);
        *machine.windows.borrow_mut() = vec![
            window(1, 9_001_401, false),
            window(2, 9_001_401, false),
            window(3, 1, false),
        ];
        let mut system = machine.system();
        let windows = machine.windows.clone();
        system.close = Box::new(move |id| {
            if id == 2 {
                return Err("no such view".to_owned());
            }
            // The second one goes with the first.
            windows.borrow_mut().retain(|window| window.id == 3);
            Ok(())
        });
        assert_eq!(quit(&system, &[launched("kiln", &[])]), []);
    }

    #[test]
    fn a_process_that_has_moved_to_another_app_is_not_asked_to_quit() {
        let machine = Machine::new("moved");
        machine.cgroup(&scope("kiln"), &[9_001_501, 9_001_502]);
        machine.process(9_001_502, &scope("lantern"), 1);
        assert_eq!(quit(&machine.system(), &[launched("kiln", &[])]), []);
        assert_eq!(*machine.sent.borrow(), [(Signal::Term, 9_001_501)]);
    }

    #[test]
    fn each_apps_processes_are_read_just_before_its_turn() {
        let machine = Rc::new(Machine::new("turns"));
        machine.cgroup(&scope("kiln"), &[9_001_601]);
        machine.cgroup(&scope("lantern"), &[9_001_602]);
        let mut system = machine.system();
        let during = machine.clone();
        system.send = Box::new(move |signal, pid| {
            during.sent.borrow_mut().push((signal, pid));
            // While kiln is being asked, lantern starts another process.
            if pid == 9_001_601 {
                during.cgroup(&scope("lantern"), &[9_001_602, 9_001_603]);
            }
            Ok(())
        });
        let apps = [launched("kiln", &[]), launched("lantern", &[])];
        assert_eq!(quit(&system, &apps), []);
        let pids: Vec<u32> = machine.sent.borrow().iter().map(|(_, pid)| *pid).collect();
        assert_eq!(pids, [9_001_601, 9_001_602, 9_001_603]);
    }

    #[test]
    fn an_app_is_ended_by_the_cgroups_it_has_when_the_click_comes() {
        let named = launched("kiln", &[]);
        let mut grown = named.clone();
        grown.cgroups.push(scope("kiln-helper"));
        let running = [launched("lantern", &[]), grown.clone()];
        assert_eq!(latest(&running, &named).cgroups, grown.cgroups);
        // Not in the latest reading: what it was named with.
        assert_eq!(latest(&[], &named).cgroups, named.cgroups);
    }

    #[test]
    fn the_list_keeps_its_order_while_the_window_is_open() {
        let mut order = Vec::new();
        let list = |names: &[&str]| names.iter().map(|name| app(name, &[])).collect::<Vec<_>>();
        let first = held(&mut order, list(&["a", "b", "c"]));
        assert_eq!(names(&first), ["a", "b", "c"]);
        // Another order from the reading, one gone and a new one.
        let next = held(&mut order, list(&["c", "d", "a"]));
        assert_eq!(names(&next), ["a", "c", "d"]);
        let last = held(&mut order, list(&["d", "b", "a", "c"]));
        assert_eq!(names(&last), ["a", "b", "c", "d"]);
    }

    #[test]
    fn a_window_list_that_stops_coming_does_not_turn_a_close_into_a_signal() {
        let machine = Machine::new("list-stops");
        machine.cgroup(&scope("kiln"), &[9_001_701]);
        machine.cgroup(&scope("lantern"), &[9_001_702]);
        let mut system = machine.system();
        // Wayfire answers once, then not at all.
        let answered = std::cell::Cell::new(false);
        system.windows = Box::new(move || {
            if answered.replace(true) {
                return Vec::new();
            }
            vec![window(1, 9_001_701, false), window(2, 9_001_702, false)]
        });
        let apps = [launched("kiln", &[]), launched("lantern", &[])];
        assert_eq!(quit(&system, &apps), []);
        assert_eq!(*machine.closed.borrow(), [1, 2]);
        assert!(machine.sent.borrow().is_empty());
    }
}
