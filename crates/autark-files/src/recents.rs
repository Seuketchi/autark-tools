//! Recents: the files apps say were used lately (GTK's `recently-used.xbel`, through
//! `gtk::RecentManager`), newest first, those still there only. `Location::Recents` lists them.

use std::path::PathBuf;
use std::rc::Rc;

use gtk::gio;
use gtk::prelude::*;

use crate::entry::Entry;
use crate::menus::Ctx;
use crate::window::Window;

pub const ACTIONS: &[&str] = &[];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[];
pub const KEYS: &[(&str, &str)] = &[];

/// How many recent files are listed at most.
const MOST: usize = 200;

pub fn install(_win: &Rc<Window>) {}

pub fn menu(_win: &Window, _ctx: &Ctx) -> Option<gio::Menu> {
    None
}

/// The recently used files, newest first.
pub fn items() -> Vec<Entry> {
    let used = gtk::RecentManager::default()
        .items()
        .into_iter()
        .filter(|info| info.is_local())
        .filter_map(|info| {
            let path = gio::File::for_uri(&info.uri()).path()?;
            Some((path, info.modified().to_unix()))
        })
        .collect();
    newest(used)
}

/// The paths that still exist as entries, newest first, each once, at most `MOST`.
fn newest(mut used: Vec<(PathBuf, i64)>) -> Vec<Entry> {
    used.sort_by_key(|(_, when)| std::cmp::Reverse(*when));
    let mut seen = std::collections::HashSet::new();
    used.into_iter()
        .filter(|(path, _)| seen.insert(path.clone()))
        .filter_map(|(path, _)| Entry::read(&path))
        // A folder in Recents is a place, not a file used; links to gone files are left out too.
        .filter(|entry| !entry.is_dir && !entry.broken)
        .take(MOST)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_first_once_each_and_only_what_is_there() {
        let dir = std::env::temp_dir().join(format!("autark-recents-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("folder")).unwrap();
        for file in ["old.txt", "new.txt", "middle.txt"] {
            std::fs::write(dir.join(file), "").unwrap();
        }
        let at = |name: &str, when: i64| (dir.join(name), when);
        let entries = newest(vec![
            at("old.txt", 10),
            at("new.txt", 30),
            at("gone.txt", 40),
            at("folder", 50),
            at("middle.txt", 20),
            at("new.txt", 5),
        ]);
        let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, ["new.txt", "middle.txt", "old.txt"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
