//! `autark-showdesktop`: bind it to Super+D. It minimises every open window and remembers which it hid; run it again
//! with everything hidden and it brings those back, the focused one last so it keeps focus. It's Wayfire's wm-actions
//! "show desktop" done differently on purpose: that one, as soon as any window comes back (say from the dock), brings
//! all the others back too, where here only the window you ask for returns.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use autark_common::toplevels::{self, Window};

fn main() {
    let windows: Rc<RefCell<Vec<Window>>> = Rc::default();
    let seen = windows.clone();
    let toplevels = match toplevels::watch(move |all| *seen.borrow_mut() = all.to_vec()) {
        Ok(toplevels) => toplevels,
        Err(error) => {
            eprintln!(
                "autark-showdesktop: can't reach the compositor (is foreign-toplevel on in Wayfire?): {error}"
            );
            std::process::exit(1);
        }
    };
    let windows = windows.borrow().clone();
    let visible: Vec<&Window> = windows.iter().filter(|window| !window.minimized).collect();
    if !visible.is_empty() {
        remember(&visible);
        for window in visible {
            toplevels.set_minimized(window.id, true);
        }
        return;
    }
    // Everything is hidden: restore what this hid, or everything when there's no record.
    for (id, focused) in to_bring_back(&windows, &recalled()) {
        if focused {
            toplevels.activate(id);
        } else {
            toplevels.set_minimized(id, false);
        }
    }
    forget();
}

/// The windows to bring back, by ID, with whether each had focus, the focused one last so it ends up in front: those
/// the record names, found by app ID and title, then a record whose title changed while hidden (music, a terminal
/// job, a mail count) takes a window of its app that nothing else claimed. With no record, or none found, everything.
fn to_bring_back(windows: &[Window], hidden: &[(String, String, bool)]) -> Vec<(u32, bool)> {
    let mut claimed: Vec<Option<bool>> = vec![None; windows.len()];
    let mut unmatched = Vec::new();
    for (app, title, focused) in hidden {
        match windows.iter().enumerate().position(|(index, window)| {
            claimed[index].is_none() && window.app_id == *app && window.title == *title
        }) {
            Some(index) => claimed[index] = Some(*focused),
            None => unmatched.push((app, *focused)),
        }
    }
    for (app, focused) in unmatched {
        if let Some(index) = windows
            .iter()
            .enumerate()
            .position(|(index, window)| claimed[index].is_none() && window.app_id == *app)
        {
            claimed[index] = Some(focused);
        }
    }
    let mut back: Vec<(u32, bool)> = windows
        .iter()
        .zip(&claimed)
        .filter_map(|(window, focused)| focused.map(|focused| (window.id, focused)))
        .collect();
    if back.is_empty() {
        back = windows.iter().map(|window| (window.id, false)).collect();
    }
    back.sort_by_key(|(_, focused)| *focused);
    back
}

fn state_file() -> PathBuf {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    runtime.join("autark").join("showdesktop")
}

/// One line per window: app ID, title, whether it had focus. Window IDs change between runs, so these are how it finds them again.
fn remember(windows: &[&Window]) {
    let text: String = windows
        .iter()
        .map(|window| {
            format!(
                "{}\t{}\t{}\n",
                window.app_id,
                window.title.replace(['\t', '\n'], " "),
                window.activated
            )
        })
        .collect();
    let path = state_file();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, text);
}

fn recalled() -> Vec<(String, String, bool)> {
    std::fs::read_to_string(state_file())
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let mut parts = line.split('\t');
            Some((
                parts.next()?.to_owned(),
                parts.next()?.to_owned(),
                parts.next()? == "true",
            ))
        })
        .collect()
}

fn forget() {
    let _ = std::fs::remove_file(state_file());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(id: u32, app: &str, title: &str) -> Window {
        Window {
            id,
            app_id: app.into(),
            title: title.into(),
            minimized: true,
            ..Window::default()
        }
    }

    fn record(app: &str, title: &str, focused: bool) -> (String, String, bool) {
        (app.into(), title.into(), focused)
    }

    #[test]
    fn a_window_whose_title_changed_while_hidden_still_comes_back() {
        let windows = [
            window(1, "foot", "make — done"),
            window(2, "firefox", "News"),
            window(3, "mpv", "other video"),
        ];
        let hidden = [
            record("foot", "make — building", true),
            record("firefox", "News", false),
        ];
        assert_eq!(to_bring_back(&windows, &hidden), [(2, false), (1, true)]);
    }

    #[test]
    fn an_exact_match_is_taken_before_a_window_of_the_same_app() {
        let windows = [window(1, "foot", "vim"), window(2, "foot", "htop")];
        let hidden = [record("foot", "make", false), record("foot", "htop", true)];
        assert_eq!(to_bring_back(&windows, &hidden), [(1, false), (2, true)]);
    }

    #[test]
    fn windows_this_did_not_hide_stay_hidden() {
        let windows = [window(1, "foot", "a"), window(2, "mpv", "b")];
        assert_eq!(
            to_bring_back(&windows, &[record("foot", "x", false)]),
            [(1, false)]
        );
    }

    #[test]
    fn with_no_record_everything_comes_back() {
        let windows = [window(1, "foot", "a"), window(2, "mpv", "b")];
        assert_eq!(to_bring_back(&windows, &[]), [(1, false), (2, false)]);
    }
}
