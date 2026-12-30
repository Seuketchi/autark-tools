//! Quit apps: a list of what is running with a Quit for each, and Quit all and Quit all but the frontmost. Quitting is
//! polite: an app with windows is asked to close them (Wayfire's `close-view`, as its close button would), so it can ask
//! about unsaved work; an app with no window is sent SIGTERM, which it can answer. Nothing here sends SIGKILL; an app that
//! stays open after a few seconds is offered Force quit instead.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use autark_common::stats::{App, is_launched_app};
use gtk::prelude::*;
use gtk::{gdk, glib, pango};

use crate::force_quit::{cgroup_of, kill, quittable};
use crate::wayfire::{self, Window};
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
    let front = frontmost(apps, windows).map(|app| app.id.as_str());
    let mut plan = Plan::default();
    for app in apps {
        let chosen = match which {
            Which::One(id) => &app.id == id,
            Which::All => true,
            Which::AllButFrontmost => Some(app.id.as_str()) != front,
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

/// Does the plan; what could not be done comes back as text.
pub fn run(plan: &Plan) -> Vec<String> {
    let mut problems = Vec::new();
    for step in &plan.steps {
        let result = match step {
            Step::Close { window } => wayfire::close(*window),
            Step::Terminate { pid } => terminate(*pid),
        };
        if let Err(err) = result {
            problems.push(format!("{step:?}: {err}"));
        }
    }
    problems
}

/// What a process that is left alone gets back.
const NOT_ENDED: &str = "not a process to end";

fn terminate(pid: u32) -> Result<(), String> {
    terminate_in(Path::new("/proc"), pid)
}

/// SIGTERM, to a process that is in a launched app now: a pid may have moved or been taken since the plan was made.
fn terminate_in(root: &Path, pid: u32) -> Result<(), String> {
    if pid <= 1
        || pid == std::process::id()
        || !cgroup_of(root, pid).is_some_and(|cgroup| is_launched_app(&cgroup))
    {
        return Err(NOT_ENDED.to_owned());
    }
    let status = std::process::Command::new("kill")
        .arg("-TERM")
        .arg(pid.to_string())
        .status()
        .map_err(|err| err.to_string())?;
    status
        .success()
        .then_some(())
        .ok_or_else(|| format!("kill exited with {status}"))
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

/// The dialog. `apps` gives the apps running now, and is asked again every second.
pub fn dialog(
    app: &gtk::Application,
    parent: Option<&gtk::Window>,
    apps: Rc<dyn Fn() -> Vec<App>>,
) {
    let window = gtk::Window::builder()
        .application(app)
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
        .label("Each app is asked to close, so it can ask about unsaved work. One that stays open can be force quit.")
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

    let done = gtk::Button::with_label("Done");
    let all_but = gtk::Button::with_label("Quit all but frontmost");
    let all = gtk::Button::with_label("Quit all");
    all.add_css_class("destructive");
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.add_css_class("buttons");
    buttons.append(&done);
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    buttons.append(&spacer);
    buttons.append(&all_but);
    buttons.append(&all);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.add_css_class("app-content");
    content.append(&gtk::WindowHandle::builder().child(&head).build());
    content.append(&scroller);
    content.append(&buttons);
    window.set_child(Some(&content));

    let asked: Rc<RefCell<HashMap<String, Instant>>> = Rc::default();
    let act = {
        let (apps, asked) = (apps.clone(), asked.clone());
        Rc::new(move |which: Which| {
            let running = quittable(&apps());
            let plan = plan(&running, &wayfire::list(), &which);
            for problem in run(&plan) {
                eprintln!("monitor: quitting: {problem}");
            }
            let now = Instant::now();
            asked
                .borrow_mut()
                .extend(plan.apps.into_iter().map(|id| (id, now)));
        })
    };

    let fill = {
        let (list, asked, act, apps) = (list.clone(), asked.clone(), act.clone(), apps.clone());
        let (all, all_but) = (all.clone(), all_but.clone());
        move || {
            // Built fresh, then patched onto the list: a row that is still there stays, so a click on it isn't lost.
            let fresh = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let running = quittable(&apps());
            // An app that is gone is no longer waited for.
            asked
                .borrow_mut()
                .retain(|id, _| running.iter().any(|app| &app.id == id));
            for app in &running {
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
                let waited = asked.borrow().get(&app.id).map(Instant::elapsed);
                let state = state(waited);
                let button = gtk::Button::with_label(match state {
                    State::Stuck => "Force quit",
                    _ => "Quit",
                });
                if state != State::Idle {
                    let chip = gtk::Label::new(Some(match state {
                        State::Stuck => "Still open",
                        _ => "Closing…",
                    }));
                    chip.add_css_class("flag");
                    row.append(&chip);
                }
                button.set_valign(gtk::Align::Center);
                if state == State::Stuck {
                    button.add_css_class("destructive");
                }
                button.set_sensitive(state != State::Closing);
                let (act, id, target) = (act.clone(), app.id.clone(), app.clone());
                button.connect_clicked(move |_| match state {
                    State::Stuck => {
                        if let Err(err) = kill(&target) {
                            eprintln!("monitor: force quitting {}: {err}", target.name);
                        }
                    }
                    _ => act(Which::One(id.clone())),
                });
                row.append(&button);
                // Its button does what this state says to this app.
                row.set_widget_name(&format!("quit:{}:{state:?}", app.id));
                fresh.append(&row);
            }
            if running.is_empty() {
                let empty = gtk::Label::new(Some("No apps are running"));
                empty.add_css_class("note");
                fresh.append(&empty);
            }
            patch(&list, &fresh);
            all.set_sensitive(!running.is_empty());
            all_but.set_sensitive(running.len() > 1);
        }
    };
    fill();
    let fill = Rc::new(fill);
    let weak = window.downgrade();
    {
        let fill = fill.clone();
        glib::timeout_add_local(Duration::from_secs(1), move || {
            if weak.upgrade().is_none() {
                return glib::ControlFlow::Break;
            }
            fill();
            glib::ControlFlow::Continue
        });
    }

    let w = window.clone();
    done.connect_clicked(move |_| w.close());
    let (a, f) = (act.clone(), fill.clone());
    all.connect_clicked(move |_| {
        a(Which::All);
        f();
    });
    let (a, f) = (act, fill);
    all_but.connect_clicked(move |_| {
        a(Which::AllButFrontmost);
        f();
    });
    let keys = gtk::EventControllerKey::new();
    let w = window.clone();
    keys.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape {
            w.close();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    window.add_controller(keys);
    window.present();
}

#[cfg(test)]
mod tests {
    use super::*;
    use autark_common::stats::Process;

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

    #[test]
    fn only_a_process_that_is_in_a_launched_app_at_the_time_is_ended() {
        const USER: &str = "/user.slice/user-1000.slice/user@1000.service";
        let cgroups = [
            format!("{USER}/app.slice/autark-bar.service"),
            format!("{USER}/app.slice/app-autark-autark\\x2dwallpaper-0a1b2c3d.scope"),
            "/user.slice/user-1000.slice/session-1.scope".to_owned(),
            format!("{USER}/app.slice/app-autark-firefox-e220ffcf.scope"),
        ];
        let cgroups: Vec<&str> = cgroups.iter().map(String::as_str).collect();
        let (root, pids) = crate::force_quit::processes_in("ended", &cgroups);
        // One with no cgroup to read is left too.
        for pid in [pids[0], pids[1], pids[2], 9_100_000] {
            assert_eq!(terminate_in(&root, pid), Err(NOT_ENDED.to_owned()), "{pid}");
        }
        // The launched app's is sent on to `kill`, which finds no such process.
        assert_ne!(terminate_in(&root, pids[3]), Err(NOT_ENDED.to_owned()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn init_and_this_app_are_never_signalled() {
        assert!(terminate(1).is_err());
        assert!(terminate(std::process::id()).is_err());
    }
}
