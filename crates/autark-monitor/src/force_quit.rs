//! Force quit: the dialog (also opened from anywhere with Ctrl+Alt+Esc, which runs
//! `autark-monitor --force-quit`) and the kill itself.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use autark_common::stats::{App, is_launched_app};
use gtk::prelude::*;
use gtk::{glib, pango};

use crate::actions::{Lent, close_on_escape, error_line, say, show_error};
use crate::quit_apps::latest;
use crate::wayfire::Window;
use crate::window::app_icon;

/// The cgroup `pid` is in now, from `<root>/<pid>/cgroup`; `root` is `/proc`.
pub(crate) fn cgroup_of(root: &Path, pid: u32) -> Option<String> {
    let text = std::fs::read_to_string(root.join(pid.to_string()).join("cgroup")).ok()?;
    text.lines()
        .find_map(|line| line.strip_prefix("0::"))
        // A cgroup that has been removed reads with this after it, and says nothing about where the process is now.
        .filter(|cgroup| !cgroup.ends_with(" (deleted)"))
        .map(str::to_owned)
}

/// What ends a process: Quit asks with SIGTERM, only Force quit sends SIGKILL.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Signal {
    Term,
    Kill,
}

/// Why something was not ended.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    /// It is not there any more, or is not what was named: nothing was signalled.
    Gone,
    Failed(String),
}

type Send = Box<dyn Fn(Signal, u32) -> Result<(), String>>;

/// The machine as Quit and Force quit reach it: where `/proc` and the cgroups are, the open windows, and how a window is
/// closed and a process signalled. The tests give it made-up trees and only write down what would be sent.
pub(crate) struct System {
    pub proc: PathBuf,
    pub cgroups: PathBuf,
    pub windows: Box<dyn Fn() -> Vec<Window>>,
    pub close: Box<dyn Fn(i64) -> Result<(), String>>,
    pub send: Send,
}

/// What a process that is left alone gets back.
pub(crate) const NOT_ENDED: &str = "not a process to end";

impl System {
    /// This machine. `AUTARK_PROC_ROOT` and `AUTARK_CGROUP_ROOT` point the look harness at made-up trees.
    pub fn real() -> Self {
        Self {
            proc: crate::ports::proc_root(),
            cgroups: cgroup_root(),
            windows: Box::new(crate::wayfire::list),
            close: Box::new(crate::wayfire::close),
            send: Box::new(kill_command),
        }
    }

    /// Never the init process, nor this app.
    pub fn signal(&self, signal: Signal, pid: u32) -> Result<(), String> {
        if pid <= 1 || pid == std::process::id() {
            return Err(NOT_ENDED.to_owned());
        }
        (self.send)(signal, pid)
    }
}

fn cgroup_root() -> PathBuf {
    match std::env::var_os("AUTARK_CGROUP_ROOT").filter(|named| !named.is_empty()) {
        Some(named) => crate::ports::root_from(Some(&named), std::env::var_os("HOME").as_deref()),
        None => PathBuf::from("/sys/fs/cgroup"),
    }
}

/// Runs `kill`. A process that has already ended is what was wanted, and no failure.
fn kill_command(signal: Signal, pid: u32) -> Result<(), String> {
    let name = match signal {
        Signal::Term => "-TERM",
        Signal::Kill => "-KILL",
    };
    let out = std::process::Command::new("kill")
        .env("LC_ALL", "C")
        .arg(name)
        .arg(pid.to_string())
        .output()
        .map_err(|err| err.to_string())?;
    let said = String::from_utf8_lossy(&out.stderr);
    if out.status.success() || said.contains("No such process") {
        Ok(())
    } else {
        Err(said.trim().to_owned())
    }
}

/// The pids these cgroups hold now, with those of their sub-cgroups. Only a launched app's cgroups are read, whatever
/// the list says. A cgroup is written as `autark-stats` does, with no leading `/`.
pub(crate) fn pids_now(system: &System, cgroups: &[String]) -> Vec<u32> {
    let mut pids = Vec::new();
    for (_, own) in live(system, cgroups) {
        pids.extend(own);
    }
    pids
}

/// Each of these cgroups that is a launched app's and holds processes now, with them.
fn live(system: &System, cgroups: &[String]) -> Vec<(String, Vec<u32>)> {
    cgroups
        .iter()
        .map(|cgroup| cgroup.trim_start_matches('/'))
        .map(|cgroup| {
            let mut pids = Vec::new();
            procs(&system.cgroups, cgroup, &mut pids);
            (cgroup.to_owned(), pids)
        })
        .filter(|(_, pids)| !pids.is_empty())
        .collect()
}

fn procs(root: &Path, cgroup: &str, pids: &mut Vec<u32>) {
    if !is_launched_app(&format!("/{cgroup}")) {
        return;
    }
    let dir = root.join(cgroup);
    if let Ok(text) = std::fs::read_to_string(dir.join("cgroup.procs")) {
        pids.extend(
            text.lines()
                .filter_map(|line| line.trim().parse::<u32>().ok()),
        );
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir())
            && let Some(name) = entry.file_name().to_str()
        {
            procs(root, &format!("{cgroup}/{name}"), pids);
        }
    }
}

/// Whether `pid` is in one of these cgroups now, or in one below it, and that is a launched app's.
pub(crate) fn within(proc: &Path, pid: u32, cgroups: &[String]) -> bool {
    cgroup_of(proc, pid).is_some_and(|now| {
        is_launched_app(&now)
            && cgroups.iter().any(|cgroup| {
                now.trim_start_matches('/')
                    .strip_prefix(cgroup.trim_start_matches('/'))
                    .is_some_and(|below| below.is_empty() || below.starts_with('/'))
            })
    })
}

/// Kills every process an app has now: through each of its cgroups' `cgroup.kill`, or one process at a time where that
/// isn't allowed. The pids are read here, never taken from a reading.
pub(crate) fn kill_in(system: &System, cgroups: &[String]) -> Result<(), Failure> {
    let me = std::process::id();
    let found = live(system, cgroups);
    if found.is_empty() {
        return Err(Failure::Gone);
    }
    let mut left = Vec::new();
    for (cgroup, pids) in found {
        // `cgroup.kill` takes everything under it, so a cgroup this app is in is gone through one process at a time.
        let whole = !pids.contains(&me)
            && std::fs::write(system.cgroups.join(&cgroup).join("cgroup.kill"), "1").is_ok();
        if !whole {
            left.push(cgroup);
        }
    }
    let mut problem = Ok(());
    // Each is read again just before its turn: what took the write is gone by now, and these may have started more.
    for cgroup in &left {
        for pid in pids_now(system, std::slice::from_ref(cgroup)) {
            if pid <= 1 || pid == me || !within(&system.proc, pid, cgroups) {
                continue;
            }
            if let Err(err) = system.signal(Signal::Kill, pid) {
                problem = Err(Failure::Failed(err));
            }
        }
    }
    problem
}

/// Kills one process of an app, if it is still the one that was picked: the same pid, started at the same time, and still
/// in one of the app's cgroups.
pub(crate) fn kill_process_in(
    system: &System,
    cgroups: &[String],
    pid: u32,
    start: u64,
) -> Result<(), Failure> {
    // A start time of 0 was never read, and says nothing about which process this is.
    let same = start != 0 && process_start(&system.proc, pid) == Some(start);
    if !same || !within(&system.proc, pid, cgroups) {
        return Err(Failure::Gone);
    }
    system.signal(Signal::Kill, pid).map_err(Failure::Failed)
}

/// When `pid` started, in clock ticks since boot: field 22 of `<root>/<pid>/stat`.
fn process_start(root: &Path, pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(root.join(pid.to_string()).join("stat")).ok()?;
    // The name before it may hold spaces and brackets.
    let after = &stat[stat.rfind(')')? + 1..];
    after.split_whitespace().nth(19)?.parse().ok()
}

/// Apps worth offering: ones the user started, not the desktop's own services or this app. The biggest
/// memory user comes first, which is where the dialog starts when memory runs low.
pub fn quittable(apps: &[App]) -> Vec<App> {
    let me = std::process::id();
    let mut apps: Vec<App> = apps
        .iter()
        // One with no cgroup has nothing that could be ended.
        .filter(|app| {
            is_launched_app(&app.id)
                && !app.cgroups.is_empty()
                && !app.processes.iter().any(|process| process.pid == me)
        })
        .cloned()
        .collect();
    apps.sort_by_key(|app| std::cmp::Reverse(app.memory));
    apps
}

/// The row the dialog opens with: the app asked for, or none when that one is not offered, so that the button never
/// stands ready for an app nobody picked. With none asked for, the first, which is the biggest memory user.
fn starting_row(apps: &[App], select: Option<&str>) -> Option<usize> {
    match select {
        Some(id) => apps.iter().position(|app| app.id == id),
        None => (!apps.is_empty()).then_some(0),
    }
}

/// Shows the Force quit window. `flagged` says which apps get a "Busy" note. Its list is made once, from the first
/// figures there are: opened before any, it waits for them.
pub(crate) fn dialog(
    lent: &Lent,
    parent: Option<&gtk::Window>,
    flagged: impl Fn(&str) -> bool + 'static,
    select: Option<&str>,
) {
    // Belonging to the app keeps it running while the window is open on its own.
    let window = gtk::Window::builder()
        .application(&lent.app)
        .title("Force quit")
        .default_width(420)
        .resizable(false)
        .modal(parent.is_some())
        .build();
    window.set_transient_for(parent);
    window.add_css_class("force-quit");
    autark_common::app::adopt(&window);
    window.set_titlebar(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));

    let title = gtk::Label::builder()
        .label("Force quit an app")
        .xalign(0.0)
        .build();
    title.add_css_class("title");
    let note = gtk::Label::builder()
        .label("Unsaved changes will be lost. Ctrl+Alt+Esc opens this from anywhere.")
        .xalign(0.0)
        .wrap(true)
        .build();
    note.add_css_class("note");
    let head = gtk::Box::new(gtk::Orientation::Vertical, 4);
    head.add_css_class("head");
    head.append(&title);
    head.append(&note);

    let list = gtk::ListBox::new();
    list.add_css_class("apps");
    list.add_css_class("app-list");
    let empty = gtk::Label::new(Some("Reading your apps…"));
    empty.add_css_class("note");
    list.set_placeholder(Some(&empty));
    let error = error_line();

    let cancel = gtk::Button::with_label("Cancel");
    let quit = gtk::Button::with_label("Force quit");
    quit.add_css_class("destructive-action");
    quit.set_sensitive(false);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.add_css_class("buttons");
    buttons.set_halign(gtk::Align::End);
    buttons.append(&cancel);
    buttons.append(&quit);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.add_css_class("app-content");
    content.append(&gtk::WindowHandle::builder().child(&head).build());
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(380)
        .child(&list)
        .build();
    content.append(&scroller);
    content.append(&error);
    content.append(&buttons);
    window.set_child(Some(&content));

    let apps: Rc<RefCell<Vec<App>>> = Rc::default();
    let picked = {
        let apps = apps.clone();
        move |list: &gtk::ListBox| {
            let row = list.selected_row()?;
            apps.borrow().get(row.index() as usize).cloned()
        }
    };
    let update_button: Rc<dyn Fn(&gtk::ListBox)> = {
        let (picked, quit, old) = (picked.clone(), quit.clone(), lent.figures_old.clone());
        Rc::new(move |list| {
            let app = picked(list);
            quit.set_label(&app.as_ref().map_or("Force quit".to_owned(), |app| {
                format!("Force quit {}", app.name)
            }));
            quit.set_sensitive(app.is_some() && !old());
        })
    };
    let update = update_button.clone();
    list.connect_selected_rows_changed(move |list| update(list));

    // Fills the list once there is something to fill it with; says whether it has.
    let fill: Rc<dyn Fn() -> bool> = {
        let (list, cancel, apps) = (list.downgrade(), cancel.downgrade(), apps.clone());
        let (lent, select) = (lent.clone(), select.map(str::to_owned));
        let window = window.downgrade();
        Rc::new(move || {
            let (Some(list), Some(cancel), Some(window)) =
                (list.upgrade(), cancel.upgrade(), window.upgrade())
            else {
                return true;
            };
            let found = quittable(&(lent.apps)());
            if found.is_empty() && (lent.figures_old)() {
                return false;
            }
            empty.set_label("No apps are open");
            for app in &found {
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                row.append(&app_icon(app, 20));
                let name = gtk::Label::builder()
                    .label(&app.name)
                    .xalign(0.0)
                    .hexpand(true)
                    .ellipsize(pango::EllipsizeMode::End)
                    .build();
                row.append(&name);
                if flagged(&app.id) {
                    let flag = gtk::Label::new(Some("Busy"));
                    flag.add_css_class("flag");
                    row.append(&flag);
                }
                list.append(&row);
            }
            let row = starting_row(&found, select.as_deref())
                .and_then(|index| list.row_at_index(index as i32));
            apps.replace(found);
            // A window has the keyboard on the row it starts at, and a list selects the row it is focused on. With no
            // row to start at, Cancel takes the keyboard instead.
            match row {
                Some(row) => {
                    list.select_row(Some(&row));
                    row.grab_focus();
                }
                None => gtk::prelude::GtkWindowExt::set_focus(&window, Some(&cancel)),
            }
            true
        })
    };

    let (weak, again) = (window.downgrade(), lent.clone());
    cancel.connect_clicked(move |_| {
        if let Some(window) = weak.upgrade() {
            window.close();
        }
    });
    let (weak, list_ref) = (window.downgrade(), list.downgrade());
    quit.connect_clicked(move |_| {
        let Some(app) = list_ref.upgrade().as_ref().and_then(&picked) else {
            return;
        };
        if (again.figures_old)() {
            return;
        }
        // The list was filled when the window opened; the app may have more cgroups by now.
        let app = latest(&quittable(&(again.apps)()), &app);
        match kill_in(&System::real(), &app.cgroups) {
            Ok(()) => {
                if let Some(window) = weak.upgrade() {
                    window.close();
                }
            }
            // The window stays, on the row it was on.
            Err(failure) => show_error(&error, Some(&say("force quit", &app.name, &failure))),
        }
        (again.changed)();
    });
    close_on_escape(&window);
    window.present();
    let mut filled = fill();
    if !filled {
        gtk::prelude::GtkWindowExt::set_focus(&window, Some(&cancel));
    }
    let (weak, list) = (window.downgrade(), list.downgrade());
    glib::timeout_add_local(Duration::from_millis(200), move || {
        let (Some(window), Some(list)) = (weak.upgrade(), list.upgrade()) else {
            return glib::ControlFlow::Break;
        };
        if !window.is_visible() {
            return glib::ControlFlow::Break;
        }
        if !filled {
            filled = fill();
        }
        update_button(&list);
        glib::ControlFlow::Continue
    });
}

/// A made-up machine for the tests: `/proc` and cgroup trees with pids above `pid_max`, and a record of what was sent
/// in place of sending it.
#[cfg(test)]
pub(crate) mod made_up {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;

    use super::{Signal, System};
    use crate::wayfire::Window;

    pub const USER: &str = "user.slice/user-1000.slice/user@1000.service";

    pub fn scope(name: &str) -> String {
        format!("{USER}/app.slice/app-autark-{name}-0a1b2c3d.scope")
    }

    pub struct Machine {
        pub root: PathBuf,
        pub windows: Rc<RefCell<Vec<Window>>>,
        pub sent: Rc<RefCell<Vec<(Signal, u32)>>>,
        pub closed: Rc<RefCell<Vec<i64>>>,
    }

    impl Machine {
        pub fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("autark-mon-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            Self {
                root,
                windows: Rc::default(),
                sent: Rc::default(),
                closed: Rc::default(),
            }
        }

        /// The cgroup `cgroup`, holding these, each with its `/proc` folder; a process's start time is its pid's last digits.
        pub fn cgroup(&self, cgroup: &str, pids: &[u32]) {
            let dir = self.root.join("cg").join(cgroup);
            std::fs::create_dir_all(&dir).unwrap();
            let procs: String = pids.iter().map(|pid| format!("{pid}\n")).collect();
            std::fs::write(dir.join("cgroup.procs"), procs).unwrap();
            for &pid in pids {
                self.process(pid, cgroup, u64::from(pid % 1000));
            }
        }

        /// What `/proc` says of `pid` now.
        pub fn process(&self, pid: u32, cgroup: &str, start: u64) {
            let dir = self.root.join("proc").join(pid.to_string());
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("cgroup"), format!("0::/{cgroup}\n")).unwrap();
            let zeros = "0 ".repeat(18);
            std::fs::write(
                dir.join("stat"),
                format!("{pid} (a b) S {zeros}{start} 0 0\n"),
            )
            .unwrap();
        }

        /// What was written to the cgroup's `cgroup.kill`.
        pub fn killed(&self, cgroup: &str) -> Option<String> {
            std::fs::read_to_string(self.root.join("cg").join(cgroup).join("cgroup.kill")).ok()
        }

        /// Makes the cgroup's `cgroup.kill` refuse the write.
        pub fn refuse_whole_kill(&self, cgroup: &str) {
            std::fs::create_dir_all(self.root.join("cg").join(cgroup).join("cgroup.kill")).unwrap();
        }

        pub fn system(&self) -> System {
            let (windows, sent, closed) =
                (self.windows.clone(), self.sent.clone(), self.closed.clone());
            System {
                proc: self.root.join("proc"),
                cgroups: self.root.join("cg"),
                windows: Box::new(move || windows.borrow().clone()),
                close: Box::new(move |id| {
                    closed.borrow_mut().push(id);
                    Ok(())
                }),
                send: Box::new(move |signal, pid| {
                    sent.borrow_mut().push((signal, pid));
                    Ok(())
                }),
            }
        }
    }

    impl Drop for Machine {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(Path::new(&self.root));
        }
    }
}

/// A made-up `/proc` with one process in each of these cgroups. The pids are above `pid_max`, so no signal from a test
/// reaches anything.
#[cfg(test)]
pub(crate) fn processes_in(name: &str, cgroups: &[&str]) -> (std::path::PathBuf, Vec<u32>) {
    let root = std::env::temp_dir().join(format!("autark-mon-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let pids = (9_000_000..)
        .zip(cgroups)
        .map(|(pid, cgroup)| {
            let dir = root.join(pid.to_string());
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("cgroup"), format!("0::{cgroup}\n")).unwrap();
            pid
        })
        .collect();
    (root, pids)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str, memory: u64, pids: &[u32]) -> App {
        App {
            id: id.to_owned(),
            cgroups: vec![id.to_owned()],
            name: id.to_owned(),
            memory,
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

    fn ids(apps: &[App]) -> Vec<&str> {
        apps.iter().map(|app| app.id.as_str()).collect()
    }

    #[test]
    fn the_biggest_memory_user_comes_first() {
        let apps = [
            app("/app.slice/app-small-1.scope", 10, &[]),
            app("/app.slice/app-big-1.scope", 300, &[]),
            app("/app.slice/app-middle-1.scope", 20, &[]),
        ];
        assert_eq!(
            ids(&quittable(&apps)),
            [
                "/app.slice/app-big-1.scope",
                "/app.slice/app-middle-1.scope",
                "/app.slice/app-small-1.scope"
            ]
        );
    }

    /// Cgroups as they were recorded on a running Autark (2026-12-25), below the user's manager: the desktop's own
    /// parts and other services, beside apps that were launched. systemd puts a user service in `app.slice` unless its
    /// unit says otherwise.
    fn recorded(unit: &str) -> App {
        app(
            &format!("/user.slice/user-1000.slice/user@1000.service/{unit}"),
            1,
            &[],
        )
    }

    #[test]
    fn the_desktops_parts_and_services_are_never_offered() {
        let units = [
            "app.slice/autark-bar.service",
            "app.slice/autark-dock.service",
            "app.slice/autark-lock.service",
            "app.slice/autark-notifyd.service",
            "app.slice/oo7-daemon.service",
            "app.slice/ssh-agent.service",
            "app.slice/docker.service",
            // A service that splits itself into cgroups of its own.
            "app.slice/docker.service/app-shim.scope",
            "app.slice/dbus-:1.2-org.a11y.atspi.Registry.slice/dbus-:1.2-org.a11y.atspi.Registry@0.service",
            "app.slice/tmux-main.service",
            "app.slice/run-p706169-i13300475.scope",
            "app.slice/app-polkit\\x2dgnome\\x2dauthentication\\x2dagent\\x2d1@autostart.service",
            "app.slice/app-gnome\\x2dkeyring\\x2dssh-autostart.service",
            "app.slice/app-gnome-thing-1.socket",
            // What Wayfire's [autostart] puts through `autark-launch`: a scope named like any app's.
            "app.slice/app-autark-autark\\x2dpower-0a1b2c3d.scope",
            "app.slice/app-autark-autark\\x2dswitcher-1b2c3d4e.scope",
            "app.slice/app-autark-autark\\x2dwallpaper-2c3d4e5f.scope",
            "app.slice/app-autark-autark\\x2dnightlight-3d4e5f60.scope",
            "app.slice/app-autark-autark\\x2ddisplays-4e5f6071.scope",
            "app.slice/app-autark-autark\\x2dhw-5f607182.scope",
            "app.slice/app-autark-autark\\x2dsession-60718293.scope",
            "session.slice/dbus.service",
            "session.slice/app-inside-session.scope",
            "user.slice/docker-02e6be954ab7.scope",
            "init.scope",
        ];
        let apps: Vec<App> = units.iter().map(|unit| recorded(unit)).collect();
        assert_eq!(ids(&quittable(&apps)), Vec::<&str>::new());
    }

    #[test]
    fn launched_apps_are_offered() {
        let units = [
            "app.slice/app-autark-firefox-e220ffcf.scope",
            "app.slice/app-autark-kicad-0a1b2c3d.scope",
            "app.slice/app-autark-autark\\x2dfiles-0a1b2c3d.scope",
            "app.slice/app-autark-autark\\x2dnotes-0a1b2c3d.scope",
            "app.slice/app-autark-org.autark.Terminal-0a1b2c3d.scope",
            "app.slice/app-org.chromium.Chromium-2218381.scope",
            "app.slice/app-flatpak-org.kicad.KiCad-4242.scope",
            "app.slice/app-org.kde.konsole.slice/app-org.kde.konsole@5f0c.service",
        ];
        let apps: Vec<App> = units.iter().map(|unit| recorded(unit)).collect();
        assert_eq!(ids(&quittable(&apps)), ids(&apps));
    }

    #[test]
    fn an_app_that_was_asked_for_and_is_not_offered_leaves_nothing_selected() {
        let apps = [
            app("/app.slice/app-big-1.scope", 300, &[]),
            app("/app.slice/app-small-1.scope", 10, &[]),
        ];
        assert_eq!(
            starting_row(&apps, Some("/app.slice/autark-bar.service")),
            None
        );
        assert_eq!(
            starting_row(&apps, Some("/app.slice/app-small-1.scope")),
            Some(1)
        );
        // Opened with no app in mind, as when memory runs low, it starts at the biggest.
        assert_eq!(starting_row(&apps, None), Some(0));
        assert_eq!(starting_row(&[], None), None);
    }

    #[test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn the_dialog_opens_with_no_row_selected_for_an_app_it_does_not_offer() {
        gtk::init().expect("a display");
        let application = gtk::Application::new(None::<&str>, Default::default());
        application
            .register(None::<&gtk::gio::Cancellable>)
            .expect("an application with no ID registers without a bus");
        let apps = [app("/app.slice/app-a-1.scope", 1, &[])];
        dialog(
            &lent(&application, Rc::new(move || apps.to_vec()), Rc::default()),
            None,
            |_| false,
            Some("/app.slice/autark-bar.service"),
        );
        let window = application.windows().pop().expect("the dialog");
        spin(1000);
        let list: gtk::ListBox = find(window.upcast_ref()).expect("the list");
        assert!(list.row_at_index(0).is_some(), "the list is filled");
        assert_eq!(list.selected_row().map(|row| row.index()), None);
    }

    fn find<T: IsA<gtk::Widget>>(widget: &gtk::Widget) -> Option<T> {
        widget.clone().downcast::<T>().ok().or_else(|| {
            let mut child = widget.first_child();
            while let Some(widget) = child {
                if let Some(found) = find(&widget) {
                    return Some(found);
                }
                child = widget.next_sibling();
            }
            None
        })
    }

    fn spin(milliseconds: u64) {
        let context = glib::MainContext::default();
        let until = std::time::Instant::now() + Duration::from_millis(milliseconds);
        while std::time::Instant::now() < until {
            context.iteration(false);
        }
    }

    fn lent(
        app: &gtk::Application,
        apps: Rc<dyn Fn() -> Vec<App>>,
        old: Rc<std::cell::Cell<bool>>,
    ) -> Lent {
        Lent {
            app: app.clone(),
            apps,
            figures_old: Rc::new(move || old.get()),
            changed: Rc::new(|| {}),
        }
    }

    #[test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn a_dialog_opened_before_the_first_figures_fills_when_they_come() {
        gtk::init().expect("a display");
        let application = gtk::Application::new(None::<&str>, Default::default());
        application
            .register(None::<&gtk::gio::Cancellable>)
            .expect("an application with no ID registers without a bus");
        let old = Rc::new(std::cell::Cell::new(true));
        let apps: Rc<RefCell<Vec<App>>> = Rc::default();
        let read = apps.clone();
        dialog(
            &lent(
                &application,
                Rc::new(move || read.borrow().clone()),
                old.clone(),
            ),
            None,
            |_| false,
            None,
        );
        let window = application.windows().pop().expect("the dialog");
        spin(500);
        let list: gtk::ListBox = find(window.upcast_ref()).expect("the list");
        assert!(list.row_at_index(0).is_none());
        apps.replace(vec![app("/app.slice/app-a-1.scope", 1, &[])]);
        old.set(false);
        spin(600);
        assert_eq!(list.selected_row().map(|row| row.index()), Some(0));
        // The service stops: the list stays, and nothing can be ended.
        old.set(true);
        spin(600);
        let button = |label: &str| {
            fn walk(widget: &gtk::Widget, label: &str) -> Option<gtk::Button> {
                if let Some(button) = widget.downcast_ref::<gtk::Button>()
                    && button.label().as_deref() == Some(label)
                {
                    return Some(button.clone());
                }
                let mut child = widget.first_child();
                while let Some(next) = child {
                    if let Some(found) = walk(&next, label) {
                        return Some(found);
                    }
                    child = next.next_sibling();
                }
                None
            }
            walk(window.upcast_ref(), label)
        };
        let force = button("Force quit /app.slice/app-a-1.scope").expect("the button");
        assert!(!force.is_sensitive());
    }

    use super::made_up::{Machine, USER, scope};
    use autark_common::stats::Process;

    fn own(cgroups: &[&str]) -> Vec<String> {
        cgroups.iter().map(|cgroup| (*cgroup).to_owned()).collect()
    }

    /// Invariants 1 and 2: the pids are the ones the app's cgroups hold at the click, and only a launched app's are read.
    #[test]
    fn force_quit_reaches_only_the_cgroups_that_are_a_launched_apps_when_it_signals() {
        let machine = Machine::new("targets");
        let (kiln, helper, other) = (scope("kiln"), scope("kiln2"), scope("lantern"));
        let bar = format!("{USER}/app.slice/autark-bar.service");
        let session = "user.slice/user-1000.slice/session-1.scope".to_owned();
        machine.cgroup(&kiln, &[9_000_101]);
        machine.cgroup(&helper, &[9_000_102]);
        // The pid the reading had for Kiln is in another launched app now.
        machine.cgroup(&other, &[9_000_103]);
        machine.cgroup(&bar, &[9_000_104]);
        machine.cgroup(&session, &[9_000_105]);
        let cgroups = own(&[&kiln, &helper, &bar, &session]);
        assert_eq!(kill_in(&machine.system(), &cgroups), Ok(()));
        assert_eq!(machine.killed(&kiln).as_deref(), Some("1"));
        assert_eq!(machine.killed(&helper).as_deref(), Some("1"));
        for left in [&other, &bar, &session] {
            assert_eq!(machine.killed(left), None, "{left}");
        }
        assert_eq!(*machine.sent.borrow(), []);
    }

    #[test]
    fn where_a_cgroup_cannot_be_killed_whole_its_processes_are_read_again_with_its_sub_cgroups() {
        let machine = Machine::new("fallback");
        let kiln = scope("kiln");
        machine.cgroup(&kiln, &[9_000_201, 1, std::process::id()]);
        machine.cgroup(&format!("{kiln}/worker"), &[9_000_202]);
        machine.refuse_whole_kill(&kiln);
        // As a cgroup is written by `/proc`, with a leading slash, or by the service, without.
        assert_eq!(
            kill_in(&machine.system(), &own(&[&format!("/{kiln}")])),
            Ok(())
        );
        // Invariant 4: never the init process, never this one.
        assert_eq!(
            *machine.sent.borrow(),
            [(Signal::Kill, 9_000_201), (Signal::Kill, 9_000_202)]
        );
    }

    #[test]
    fn a_cgroup_this_app_is_in_is_not_killed_whole() {
        let machine = Machine::new("mine");
        let mine = scope("mine");
        machine.cgroup(&mine, &[9_000_301, std::process::id()]);
        assert_eq!(kill_in(&machine.system(), &own(&[&mine])), Ok(()));
        assert_eq!(machine.killed(&mine), None);
        assert_eq!(*machine.sent.borrow(), [(Signal::Kill, 9_000_301)]);
    }

    /// Invariant 6.
    #[test]
    fn an_app_that_has_gone_is_said_to_have_and_nothing_is_signalled() {
        let machine = Machine::new("gone");
        let kiln = scope("kiln");
        machine.cgroup(&kiln, &[]);
        let system = machine.system();
        for cgroups in [own(&[&kiln]), own(&[&scope("never")]), Vec::new()] {
            assert_eq!(
                kill_in(&system, &cgroups),
                Err(Failure::Gone),
                "{cgroups:?}"
            );
        }
        assert_eq!(machine.killed(&kiln), None);
        assert_eq!(*machine.sent.borrow(), []);
    }

    /// Invariant 3.
    #[test]
    fn one_process_is_killed_only_while_it_is_the_one_that_was_picked() {
        let machine = Machine::new("one");
        let (kiln, other) = (scope("kiln"), scope("lantern"));
        let system = machine.system();
        let cgroups = own(&[&kiln]);
        let kill = |pid| kill_process_in(&system, &cgroups, pid, 401);
        machine.cgroup(&kiln, &[9_000_401]);
        assert_eq!(kill(9_000_401), Ok(()));
        assert_eq!(*machine.sent.borrow(), [(Signal::Kill, 9_000_401)]);
        machine.sent.borrow_mut().clear();

        // The pid has been given to a process started later.
        machine.process(9_000_401, &kiln, 999);
        assert_eq!(kill(9_000_401), Err(Failure::Gone));
        // It has moved to another launched app.
        machine.process(9_000_401, &other, 401);
        assert_eq!(kill(9_000_401), Err(Failure::Gone));
        // It has ended.
        assert_eq!(kill(9_100_401), Err(Failure::Gone));
        // A start time that was never read says nothing.
        machine.process(9_000_401, &kiln, 0);
        assert_eq!(
            kill_process_in(&system, &cgroups, 9_000_401, 0),
            Err(Failure::Gone)
        );
        assert_eq!(*machine.sent.borrow(), []);
        // A sub-cgroup of the app's is the app's.
        machine.process(9_000_401, &format!("{kiln}/worker"), 401);
        assert_eq!(kill(9_000_401), Ok(()));
        // The same app's cgroup is no leave to end a part of the desktop, or this app.
        let bar = format!("{USER}/app.slice/autark-bar.service");
        machine.process(9_000_401, &bar, 401);
        assert_eq!(
            kill_process_in(&system, &own(&[&bar]), 9_000_401, 401),
            Err(Failure::Gone)
        );
        machine.sent.borrow_mut().clear();
        machine.process(std::process::id(), &kiln, 401);
        assert!(matches!(kill(std::process::id()), Err(Failure::Failed(_))));
        assert_eq!(*machine.sent.borrow(), []);
    }

    #[test]
    fn an_app_with_no_cgroup_to_end_is_not_offered() {
        let mut none = app("/app.slice/app-none-1.scope", 1, &[]);
        none.cgroups.clear();
        assert_eq!(ids(&quittable(&[none])), Vec::<&str>::new());
    }

    #[test]
    fn one_at_a_time_each_cgroup_is_read_at_its_turn_and_a_moved_process_is_left() {
        let machine = Rc::new(Machine::new("one-by-one"));
        let (first, second) = (scope("kiln"), scope("kiln-helper"));
        machine.cgroup(&first, &[9_000_501]);
        machine.cgroup(&second, &[9_000_502, 9_000_503]);
        machine.process(9_000_503, &scope("lantern"), 1);
        machine.refuse_whole_kill(&first);
        machine.refuse_whole_kill(&second);
        let mut system = machine.system();
        let (during, helper) = (machine.clone(), second.clone());
        system.send = Box::new(move |signal, pid| {
            during.sent.borrow_mut().push((signal, pid));
            // While the first cgroup is gone through, the second gets another process.
            if pid == 9_000_501 {
                during.cgroup(&helper, &[9_000_502, 9_000_504]);
            }
            Ok(())
        });
        assert_eq!(kill_in(&system, &own(&[&first, &second])), Ok(()));
        let pids: Vec<u32> = machine.sent.borrow().iter().map(|(_, pid)| *pid).collect();
        assert_eq!(pids, [9_000_501, 9_000_502, 9_000_504]);
    }

    #[test]
    fn services_and_this_app_are_not_offered() {
        let apps = [
            app("/system.slice/huge.service", 1000, &[]),
            app("/app.slice/app-me-1.scope", 500, &[std::process::id()]),
            app("/app.slice/app-other-1.scope", 5, &[]),
        ];
        assert_eq!(ids(&quittable(&apps)), ["/app.slice/app-other-1.scope"]);
    }
}
