//! `notifyd.toml`: every field is optional. The daemon follows the file while it runs: `banner_seconds` and `max_banners`
//! apply as soon as it is saved, and so does `weather`; `note` is read when the daemon starts.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Notifyd {
    /// How long a banner stays when the app doesn't say.
    pub banner_seconds: u32,
    /// Banners shown at once; older ones leave the screen and are kept.
    pub max_banners: usize,
    /// The note in the Pinned note widget, as a path inside the Notes vault. Without it, the
    /// first note pinned in Notes.
    pub note: Option<String>,
    /// Where to show the weather for. Weather stays off until this is set and switched on in
    /// Settings, Desktop & Dock, since each update sends the location to Open-Meteo.
    pub weather: Option<Location>,
    /// The switch for Kith's suggestions, which are gone: still read, so a file that has it isn't refused whole, and
    /// never used.
    #[serde(rename = "suggestions")]
    pub _suggestions: Option<bool>,
}

#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Location {
    pub latitude: f64,
    pub longitude: f64,
    /// Shown above the temperature.
    pub place: Option<String>,
}

impl Default for Notifyd {
    fn default() -> Self {
        Self {
            banner_seconds: 5,
            max_banners: 3,
            note: None,
            weather: None,
            _suggestions: None,
        }
    }
}

impl Notifyd {
    pub fn load() -> Self {
        Self::load_from(&autark_common::config::paths("notifyd"))
    }

    /// The first of `paths` that reads and parses; a file that doesn't parse is reported and skipped, as everywhere, so a
    /// typo while editing never stops the daemon. Defaults if there is none.
    pub fn load_from(paths: &[PathBuf]) -> Self {
        for path in paths {
            let Ok(text) = std::fs::read_to_string(path) else {
                continue;
            };
            match toml::from_str(&text) {
                Ok(config) => return config,
                Err(err) => eprintln!("{}: {err}", path.display()),
            }
        }
        Self::default()
    }
}

/// Calls `apply` with the file as it is after each save (the user's, else the system's), once per burst of writes. An
/// inotify watch through the main loop: nothing runs between saves.
pub fn follow(
    paths: Vec<PathBuf>,
    apply: impl Fn(Notifyd) + 'static,
) -> autark_common::watch::Watch {
    let watched: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
    let reread = paths.clone();
    autark_common::watch::files(&watched, move || apply(Notifyd::load_from(&reread)))
}

/// [`follow`] for where the weather is shown for alone, as Settings or a hand change it: `moved` hears a place other
/// than the one before, `from` at first, and nothing of the other saves.
pub fn follow_weather(
    paths: Vec<PathBuf>,
    from: Option<Location>,
    moved: impl Fn(Option<Location>) + 'static,
) -> autark_common::watch::Watch {
    let last = RefCell::new(from);
    follow(paths, move |config| {
        if *last.borrow() != config.weather {
            last.replace(config.weather.clone());
            moved(config.weather);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gtk::glib;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    fn dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("autark-notifyd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_first_file_that_parses_wins_and_a_typo_falls_through() {
        let dir = dir("load");
        let (user, system) = (dir.join("user.toml"), dir.join("system.toml"));
        std::fs::write(&system, "max_banners = 6\n").unwrap();
        let both = [user.clone(), system.clone()];
        assert_eq!(Notifyd::load_from(&both).max_banners, 6);
        std::fs::write(&user, "banner_seconds = 9\n").unwrap();
        let config = Notifyd::load_from(&both);
        assert_eq!((config.banner_seconds, config.max_banners), (9, 3));
        std::fs::write(&user, "banner_secs = 9\n").unwrap();
        assert_eq!(Notifyd::load_from(&both).max_banners, 6);
        assert_eq!(Notifyd::load_from(&[]), Notifyd::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Runs the default main context until `done` or a few seconds have passed.
    fn pump(done: impl Fn() -> bool) {
        let context = glib::MainContext::default();
        let end = Instant::now() + Duration::from_secs(5);
        while !done() && Instant::now() < end {
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The default main context is one thread's at a time.
    static CONTEXT: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Saves as Settings does: a temporary file renamed over the real one.
    fn save(path: &Path, text: &str) {
        let temporary = path.with_extension("tmp");
        std::fs::write(&temporary, text).unwrap();
        std::fs::rename(&temporary, path).unwrap();
    }

    /// Each fetch sends the place: only a changed one is said.
    #[test]
    fn a_changed_weather_place_is_heard_without_a_restart_and_nothing_else_is() {
        let _alone = CONTEXT.lock().unwrap_or_else(|held| held.into_inner());
        let dir = dir("weather");
        let path = dir.join("notifyd.toml");
        let at = |latitude: f64, place: &str| Location {
            latitude,
            longitude: 2.5,
            place: Some(place.to_owned()),
        };
        let written = |latitude: f64, place: &str, more: &str| {
            format!(
                "{more}[weather]\nlatitude = {latitude:?}\nlongitude = 2.5\nplace = \"{place}\"\n"
            )
        };
        let heard: Rc<RefCell<Vec<Option<Location>>>> = Rc::default();
        let _watch = follow_weather(vec![path.clone()], Some(at(1.5, "Here")), {
            let heard = heard.clone();
            move |place| heard.borrow_mut().push(place)
        });
        // Long enough for a save to be heard, when nothing is expected of it.
        let quiet = || {
            let from = Instant::now();
            pump(|| from.elapsed() > Duration::from_millis(600));
        };
        let said = |count: usize| {
            pump(|| heard.borrow().len() >= count);
            heard.borrow().clone()
        };
        save(&path, &written(1.5, "Here", "banner_seconds = 9\n"));
        quiet();
        assert_eq!(*heard.borrow(), []);
        save(&path, &written(3.5, "There", ""));
        assert_eq!(said(1), [Some(at(3.5, "There"))]);
        save(&path, &written(3.5, "There", "max_banners = 2\n"));
        quiet();
        assert_eq!(heard.borrow().len(), 1);
        save(&path, "banner_seconds = 9\n");
        assert_eq!(said(2)[1], None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saving_the_file_reaches_the_daemon_without_a_restart() {
        let _alone = CONTEXT.lock().unwrap_or_else(|held| held.into_inner());
        let dir = dir("follow");
        let path = dir.join("notifyd.toml");
        let seen: Rc<RefCell<Vec<Notifyd>>> = Rc::default();
        let _watch = follow(vec![path.clone()], {
            let seen = seen.clone();
            move |config| seen.borrow_mut().push(config)
        });
        // Settings writes atomically: a temporary file renamed over the real one.
        let save = |text: &str| {
            let temporary = dir.join(".notifyd.toml.tmp");
            std::fs::write(&temporary, text).unwrap();
            std::fs::rename(&temporary, &path).unwrap();
        };
        save("banner_seconds = 12\nmax_banners = 2\n");
        pump(|| !seen.borrow().is_empty());
        {
            let seen = seen.borrow();
            assert_eq!(seen.len(), 1);
            assert_eq!((seen[0].banner_seconds, seen[0].max_banners), (12, 2));
        }
        save("max_banners = 4\n");
        pump(|| seen.borrow().len() == 2);
        assert_eq!(seen.borrow().len(), 2);
        assert_eq!(seen.borrow()[1].max_banners, 4);
        assert_eq!(seen.borrow()[1].banner_seconds, 5);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
