//! The recording item: a red dot and "Recording" while `autark-shot record` is running, and a click stops it.
//! The recorder keeps a pid file in the runtime folder, which is all this reads. Nothing is polled: a file monitor
//! (inotify) on the folder says when `record.pid` appears, changes or goes, and then, and once at the start, the pid is
//! looked up in `/proc` to see that it is still an `autark-shot`. That also covers a pid file left behind by a recorder
//! that crashed: it names a process that is not there, so no recording shows. (A recorder that dies while it records
//! without removing its file is not seen until the file changes again: there is no event for a process ending.)

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use gtk::gio;
use gtk::prelude::*;

use crate::shared::Shared;
use crate::speak;

/// The file the recorder keeps its pid in, and the one that stops it.
const PID_FILE: &str = "record.pid";

fn folder() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("autark")
}

/// The pid a pid file says.
fn pid_in(text: &str) -> Option<u32> {
    text.trim().parse().ok()
}

/// Whether a recording is going on: the process in the pid file under `folder` is still an `autark-shot` (`proc` is where
/// `/proc` is).
fn running_in(folder: &Path, proc: &Path) -> bool {
    let Some(pid) = std::fs::read_to_string(folder.join(PID_FILE))
        .ok()
        .and_then(|text| pid_in(&text))
    else {
        return false;
    };
    std::fs::read_to_string(proc.join(pid.to_string()).join("comm"))
        .is_ok_and(|name| name.trim() == "autark-shot")
}

/// Whether an event of the monitor is about the pid file (the file it names, or the one it was renamed to).
fn concerns_pid_file(file: &gio::File, other: Option<&gio::File>) -> bool {
    [Some(file), other].into_iter().flatten().any(|f| {
        f.basename()
            .is_some_and(|name| name.as_os_str() == PID_FILE)
    })
}

/// Watches `folder` (made if it is not there, since the monitor needs it) and calls `changed` with whether a recording
/// goes on, each time the pid file is touched. The monitor must be kept alive.
fn watch(
    folder: PathBuf,
    proc: PathBuf,
    changed: impl Fn(bool) + 'static,
) -> Option<gio::FileMonitor> {
    if let Err(err) = std::fs::create_dir_all(&folder) {
        eprintln!("recording: {}: {err}", folder.display());
        return None;
    }
    let monitor = gio::File::for_path(&folder)
        .monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
        .inspect_err(|err| eprintln!("recording: watching {}: {err}", folder.display()))
        .ok()?;
    monitor.connect_changed(move |_, file, other, _event| {
        if concerns_pid_file(file, other) {
            changed(running_in(&folder, &proc));
        }
    });
    Some(monitor)
}

thread_local! {
    /// The one source of the process (the bar and the Island both ask for it), and its monitor, which must live as long.
    static SOURCE: (Shared<bool>, RefCell<Option<gio::FileMonitor>>) = start();
}

fn start() -> (Shared<bool>, RefCell<Option<gio::FileMonitor>>) {
    let (folder, proc) = (folder(), PathBuf::from("/proc"));
    // Once at the start: a pid file may be there already, and it may be a crashed recorder's.
    let shared = Shared::new(running_in(&folder, &proc));
    let monitor = watch(folder, proc, {
        let shared = shared.clone();
        move |now| {
            if now != shared.get() {
                shared.set(now);
            }
        }
    });
    (shared, RefCell::new(monitor))
}

pub fn source() -> Shared<bool> {
    SOURCE.with(|(shared, _)| shared.clone())
}

pub fn view(source: &Shared<bool>) -> gtk::Button {
    let dot = gtk::DrawingArea::builder()
        .content_width(10)
        .content_height(10)
        .valign(gtk::Align::Center)
        .build();
    dot.add_css_class("recording-dot");
    dot.set_draw_func(|area, cr, width, height| {
        cr.set_source_color(&area.color());
        cr.arc(
            f64::from(width) / 2.0,
            f64::from(height) / 2.0,
            f64::from(width.min(height)) / 2.0,
            0.0,
            std::f64::consts::TAU,
        );
        let _ = cr.fill();
    });
    let label = gtk::Label::new(Some("Recording"));
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    content.append(&dot);
    content.append(&label);
    let button = gtk::Button::builder()
        .child(&content)
        .tooltip_text("Stop recording")
        .build();
    button.add_css_class("item");
    button.add_css_class("recording");
    speak::name(&button, "Stop recording");
    button.connect_clicked(|_| {
        let stop = std::fs::create_dir_all(folder())
            .and_then(|()| std::fs::write(folder().join("record.stop"), b""));
        if let Err(err) = stop {
            eprintln!("recording: stopping it: {err}");
        }
    });
    source.watch(&button, |button, recording| button.set_visible(*recording));
    button
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("autark-recording-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A fake `/proc` with one process of this name.
    fn proc_with(dir: &Path, pid: u32, comm: &str) {
        std::fs::create_dir_all(dir.join(pid.to_string())).unwrap();
        std::fs::write(dir.join(pid.to_string()).join("comm"), format!("{comm}\n")).unwrap();
    }

    #[test]
    fn a_pid_file_means_a_recording_only_while_its_process_is_an_autark_shot() {
        let (folder, proc) = (temp("run"), temp("proc"));
        assert!(!running_in(&folder, &proc), "no pid file");
        std::fs::write(folder.join(PID_FILE), "4242\n").unwrap();
        assert!(
            !running_in(&folder, &proc),
            "a file left behind by a recorder that crashed"
        );
        proc_with(&proc, 4242, "autark-shot");
        assert!(running_in(&folder, &proc));
        proc_with(&proc, 4242, "bash");
        assert!(
            !running_in(&folder, &proc),
            "the pid belongs to another program now"
        );
        std::fs::write(folder.join(PID_FILE), "not a number").unwrap();
        assert!(!running_in(&folder, &proc));
        assert_eq!(pid_in(" 17 \n"), Some(17));
        assert_eq!(pid_in(""), None);
    }

    #[test]
    fn only_events_about_the_pid_file_count() {
        let at = |name: &str| gio::File::for_path(Path::new("/run/user/1000/autark").join(name));
        assert!(concerns_pid_file(&at(PID_FILE), None));
        assert!(!concerns_pid_file(&at("record.stop"), None));
        assert!(!concerns_pid_file(&at("other.pid"), None));
        // Written beside and renamed over it.
        assert!(concerns_pid_file(
            &at(".record.pid.tmp"),
            Some(&at(PID_FILE))
        ));
    }

    /// Runs the main loop until `done` or two seconds are up.
    fn spin(done: impl Fn() -> bool) -> bool {
        let context = gtk::glib::MainContext::default();
        let end = Instant::now() + Duration::from_secs(2);
        while !done() && Instant::now() < end {
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(5));
        }
        done()
    }

    #[test]
    fn the_monitor_hears_the_pid_file_come_and_go_with_no_timer() {
        let (folder, proc) = (temp("watch"), temp("watchproc"));
        proc_with(&proc, 7, "autark-shot");
        let last = Rc::new(Cell::new(None::<bool>));
        let _monitor = watch(folder.clone(), proc.clone(), {
            let last = last.clone();
            move |now| last.set(Some(now))
        })
        .expect("a monitor");
        // Something else in the folder is not the pid file.
        std::fs::write(folder.join("record.stop"), "").unwrap();
        std::fs::write(folder.join(PID_FILE), "7\n").unwrap();
        assert!(
            spin(|| last.get() == Some(true)),
            "the recording is noticed"
        );
        std::fs::remove_file(folder.join(PID_FILE)).unwrap();
        assert!(spin(|| last.get() == Some(false)), "and its end");
    }
}
