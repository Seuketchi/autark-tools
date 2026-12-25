//! Force quit: the dialog (also opened from anywhere with Ctrl+Alt+Esc, which runs
//! `autark-monitor --force-quit`) and the kill itself.

use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;

use autark_common::stats::{App, Process, is_launched_app};
use gtk::prelude::*;
use gtk::{gdk, glib};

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

/// The launched apps' cgroups these processes are in now, each with those of them in it: what may be killed. The list
/// was made a while ago, and a pid may have moved or been taken by something else since.
fn signal_targets(root: &Path, processes: &[Process]) -> BTreeMap<String, Vec<u32>> {
    let mut targets: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    for process in processes {
        if let Some(cgroup) = cgroup_of(root, process.pid)
            && is_launched_app(&cgroup)
        {
            targets.entry(cgroup).or_default().push(process.pid);
        }
    }
    targets
}

/// Kills every process of an app at once: through each of its cgroups' `cgroup.kill`, or one
/// process at a time where that isn't allowed.
pub fn kill(app: &App) -> Result<(), String> {
    let proc = Path::new("/proc");
    let mut left = Vec::new();
    for cgroup in signal_targets(proc, &app.processes).into_keys() {
        let file = Path::new("/sys/fs/cgroup")
            .join(cgroup.trim_start_matches('/'))
            .join("cgroup.kill");
        if std::fs::write(&file, "1").is_err() {
            left.push(cgroup);
        }
    }
    // Read again, as those whose cgroup took the write are gone by now.
    let pids: Vec<String> = signal_targets(proc, &app.processes)
        .into_iter()
        .filter(|(cgroup, _)| left.contains(cgroup))
        .flat_map(|(_, pids)| pids)
        .map(|pid| pid.to_string())
        .collect();
    if pids.is_empty() {
        return Ok(());
    }
    let status = std::process::Command::new("kill")
        .arg("-KILL")
        .args(&pids)
        .status()
        .map_err(|err| err.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("kill exited with {status}"))
    }
}

/// Apps worth offering: ones the user started, not the desktop's own services or this app. The biggest
/// memory user comes first, which is where the dialog starts when memory runs low.
pub fn quittable(apps: &[App]) -> Vec<App> {
    let me = std::process::id();
    let mut apps: Vec<App> = apps
        .iter()
        .filter(|app| {
            is_launched_app(&app.id) && !app.processes.iter().any(|process| process.pid == me)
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

/// Shows the dialog. `flagged` says which apps get a "High CPU" note.
pub fn dialog(
    app: &gtk::Application,
    parent: Option<&gtk::Window>,
    apps: Vec<App>,
    flagged: impl Fn(&str) -> bool,
    select: Option<&str>,
) {
    // Belonging to the app keeps it running while the dialog is open on its own.
    let window = gtk::Window::builder()
        .application(app)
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
        .label("Unsaved changes in the app are lost. Ctrl+Alt+Esc opens this from anywhere.")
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
    for app in &apps {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.append(&app_icon(app, 24));
        let name = gtk::Label::builder()
            .label(&app.name)
            .xalign(0.0)
            .hexpand(true)
            .build();
        row.append(&name);
        if flagged(&app.id) {
            let flag = gtk::Label::new(Some("High CPU"));
            flag.add_css_class("flag");
            row.append(&flag);
        }
        list.append(&row);
    }
    let empty = gtk::Label::new(Some("No apps are running"));
    empty.add_css_class("note");
    list.set_placeholder(Some(&empty));

    let cancel = gtk::Button::with_label("Cancel");
    let quit = gtk::Button::with_label("Force quit");
    quit.add_css_class("destructive");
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
    content.append(&buttons);
    window.set_child(Some(&content));

    let apps = Rc::new(apps);
    if let Some(row) = starting_row(&apps, select).and_then(|index| list.row_at_index(index as i32))
    {
        list.select_row(Some(&row));
    }
    let update_label = {
        let (apps, quit) = (apps.clone(), quit.clone());
        move |list: &gtk::ListBox| {
            let app = list
                .selected_row()
                .and_then(|row| apps.get(row.index() as usize));
            quit.set_label(&app.map_or("Force quit".to_owned(), |app| {
                format!("Force quit {}", app.name)
            }));
            quit.set_sensitive(app.is_some());
        }
    };
    update_label(&list);
    list.connect_selected_rows_changed(update_label);

    let w = window.clone();
    cancel.connect_clicked(move |_| w.close());
    let (w, list_ref) = (window.clone(), list.clone());
    quit.connect_clicked(move |_| {
        let Some(app) = list_ref
            .selected_row()
            .and_then(|row| apps.get(row.index() as usize))
        else {
            return;
        };
        if let Err(err) = kill(app) {
            eprintln!("monitor: force quitting {}: {err}", app.name);
        }
        w.close();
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
    // A window opens with the keyboard on its first row, and a list selects the row it is focused on. With no row to
    // start at, Cancel takes the keyboard instead.
    if list.selected_row().is_none() {
        gtk::prelude::GtkWindowExt::set_focus(&window, Some(&cancel));
    }
    window.present();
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
        let apps = [app("/app.slice/app-a-1.scope", 1, &[])];
        dialog(
            &application,
            None,
            apps.to_vec(),
            |_| false,
            Some("/app.slice/autark-bar.service"),
        );
        let window = application.windows().pop().expect("the dialog");
        let context = glib::MainContext::default();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(1);
        while std::time::Instant::now() < until {
            context.iteration(false);
        }
        let list: gtk::ListBox = find(window.upcast_ref()).expect("the list");
        assert_eq!(list.selected_row().map(|row| row.index()), None);
    }

    #[test]
    fn force_quit_reaches_only_the_cgroups_that_are_a_launched_apps_when_it_signals() {
        const USER: &str = "/user.slice/user-1000.slice/user@1000.service";
        let firefox = format!("{USER}/app.slice/app-autark-firefox-e220ffcf.scope");
        // Where a row's pids are by the time of the signal: moved, or reused by something else.
        let cgroups = [
            firefox.clone(),
            format!("{USER}/app.slice/autark-bar.service"),
            format!("{USER}/app.slice/app-autark-autark\\x2dwallpaper-0a1b2c3d.scope"),
            "/user.slice/user-1000.slice/session-1.scope".to_owned(),
            firefox.clone(),
        ];
        let cgroups: Vec<&str> = cgroups.iter().map(String::as_str).collect();
        let (root, pids) = processes_in("targets", &cgroups);
        // And one that has gone.
        let processes = app(
            "/app.slice/app-a-1.scope",
            1,
            &[&pids[..], &[9_100_000]].concat(),
        );
        assert_eq!(
            signal_targets(&root, &processes.processes),
            BTreeMap::from([(firefox, vec![pids[0], pids[4]])])
        );
        let _ = std::fs::remove_dir_all(&root);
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
