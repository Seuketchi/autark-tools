//! Following files from a GTK tool: Settings (or you, by hand) changes a config file and the tool picks it up
//! at once. Writes come as bursts of events (an atomic write is a create and a rename), so the callback runs
//! once, a moment after the last.

use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

use gio::prelude::*;

/// Keeps the monitors alive; dropping it stops the watching.
pub struct Watch {
    _state: Rc<State>,
}

struct State {
    paths: Vec<PathBuf>,
    changed: Box<dyn Fn()>,
    pending: RefCell<Option<glib::SourceId>>,
    /// One for each path and for each file that one is a link to.
    monitors: RefCell<HashMap<PathBuf, gio::FileMonitor>>,
}

/// Calls `changed` after `<name>.toml` changes, in the user's config or the system's.
pub fn config(name: &str, changed: impl Fn() + 'static) -> Watch {
    files(&crate::config::paths(name), changed)
}

/// Calls `changed` after any of `paths` is written, created or removed. They needn't exist yet. A link is followed:
/// a write to what it points at is heard, and so is the link being pointed elsewhere.
pub fn files(paths: &[impl AsRef<Path>], changed: impl Fn() + 'static) -> Watch {
    let state = Rc::new(State {
        paths: paths.iter().map(|path| path.as_ref().to_owned()).collect(),
        changed: Box::new(changed),
        pending: RefCell::default(),
        monitors: RefCell::default(),
    });
    follow(&state);
    Watch { _state: state }
}

/// Watches what the paths and their links lead to now, and nothing they led to before.
fn follow(state: &Rc<State>) {
    let wanted: Vec<PathBuf> = state
        .paths
        .iter()
        .flat_map(|path| crate::files::link_chain(path))
        .collect();
    let mut monitors = state.monitors.borrow_mut();
    monitors.retain(|path, _| wanted.contains(path));
    for path in wanted {
        if let Entry::Vacant(entry) = monitors.entry(path)
            && let Some(monitor) = monitor(entry.key(), Rc::downgrade(state))
        {
            entry.insert(monitor);
        }
    }
}

fn monitor(path: &Path, state: Weak<State>) -> Option<gio::FileMonitor> {
    let monitor = gio::File::for_path(path)
        .monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
        .ok()?;
    monitor.connect_changed(move |_, _, _, event| {
        if matches!(
            event,
            gio::FileMonitorEvent::AttributeChanged
                | gio::FileMonitorEvent::PreUnmount
                | gio::FileMonitorEvent::Unmounted
        ) {
            return;
        }
        let Some(state) = state.upgrade() else {
            return;
        };
        if let Some(earlier) = state.pending.borrow_mut().take() {
            earlier.remove();
        }
        let later = state.clone();
        let id = glib::timeout_add_local_once(Duration::from_millis(120), move || {
            later.pending.borrow_mut().take();
            // Before the callback reads, so that nothing written after it has read is missed.
            follow(&later);
            (later.changed)();
        });
        *state.pending.borrow_mut() = Some(id);
    });
    Some(monitor)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::os::unix::fs::symlink;
    use std::time::Instant;

    use super::*;

    /// Runs the loop for `time`, or until `done`.
    fn run(context: &glib::MainContext, time: Duration, done: impl Fn() -> bool) {
        let end = Instant::now() + time;
        while !done() && Instant::now() < end {
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn a_linked_file_is_heard_where_it_is_and_where_the_link_is_moved() {
        let dir = std::env::temp_dir().join(format!("autark-watch-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for folder in ["config", "dotfiles", "other"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        let link = dir.join("config/widgets.toml");
        let (first, second) = (
            dir.join("dotfiles/widgets.toml"),
            dir.join("other/widgets.toml"),
        );
        std::fs::write(&first, "1").unwrap();
        symlink("../dotfiles/widgets.toml", &link).unwrap();

        // The default one: the debounce's timeout goes to it.
        let context = glib::MainContext::default();
        context
            .with_thread_default(|| {
                let heard = Rc::new(Cell::new(0));
                let count = heard.clone();
                let _watch = files(&[&link], move || count.set(count.get() + 1));
                let told = |what: &str, change: &dyn Fn()| {
                    let before = heard.get();
                    change();
                    run(&context, Duration::from_secs(5), || heard.get() > before);
                    assert!(heard.get() > before, "not heard: {what}");
                    // The rest of the burst is not the next change's.
                    run(&context, Duration::from_millis(400), || false);
                };
                told("written in place", &|| std::fs::write(&first, "2").unwrap());
                told("replaced", &|| {
                    std::fs::write(first.with_extension("new"), "3").unwrap();
                    std::fs::rename(first.with_extension("new"), &first).unwrap();
                });
                told("the link moved", &|| {
                    std::fs::write(&second, "4").unwrap();
                    symlink("../other/widgets.toml", link.with_extension("new")).unwrap();
                    std::fs::rename(link.with_extension("new"), &link).unwrap();
                });
                told("written where it now points", &|| {
                    std::fs::write(&second, "5").unwrap()
                });

                let before = heard.get();
                std::fs::write(&first, "6").unwrap();
                run(&context, Duration::from_millis(600), || {
                    heard.get() > before
                });
                assert_eq!(
                    heard.get(),
                    before,
                    "what it pointed at before is nothing to it now"
                );
            })
            .expect("a context of its own");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
