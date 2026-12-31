//! The apps that open at login: each a line of our own in `wayfire.ini`'s `[autostart]`, started through
//! `autark-launch`, and a list of them in a file of our own, so that one switched off is remembered. Lines that
//! aren't ours, the desktop's among them, are neither listed nor touched.

use std::path::{Path, PathBuf};

use gtk::glib;

use crate::wayfire::{self, Ini};

/// An app added here, by its desktop file name, and whether it opens at the next login.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub app: String,
    pub on: bool,
}

/// What our keys in `[autostart]` start with.
const OURS: &str = "autark_startup_";

/// What each of our lines runs, before the app's name.
const LAUNCH: &str = "autark-launch ";

/// Where the two files are.
pub struct Files {
    pub ini: PathBuf,
    pub own: PathBuf,
}

/// Our own file: every app added, in the order it was added.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Own {
    #[serde(default)]
    apps: Vec<String>,
}

/// Whether a desktop file name stays one plain word on a command line, in an ini file and in the shell Wayfire
/// runs it with.
pub fn fit(app: &str) -> bool {
    !app.is_empty()
        && !app.starts_with('-')
        && app
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c))
}

impl Files {
    /// The person's own `wayfire.ini` and `~/.config/autark/startup.toml`.
    pub fn mine() -> Self {
        Files {
            ini: wayfire::ini_path(),
            own: glib::user_config_dir().join("autark/startup.toml"),
        }
    }

    /// The apps added here, in the order they were added; an error when either file is there but can't be read.
    pub fn read(&self) -> Result<Vec<Entry>, String> {
        let lines = self.lines()?;
        let mut apps = self.own()?.apps;
        // A line of ours the list lost is still an app that opens.
        for (_, app) in &lines {
            if !apps.contains(app) {
                apps.push(app.clone());
            }
        }
        Ok(apps
            .into_iter()
            .map(|app| Entry {
                on: lines.iter().any(|(_, one)| *one == app),
                app,
            })
            .collect())
    }

    /// Adds `app`, switched on.
    pub fn add(&self, app: &str) -> Result<(), String> {
        self.set(app, true)
    }

    /// Switches `app` on or off; off, it stays listed.
    pub fn set(&self, app: &str, on: bool) -> Result<(), String> {
        if !fit(app) {
            return Err(format!("{app} can't be started by name."));
        }
        let lines = self.lines()?;
        let mut own = self.own()?;
        // Listed first: a failure between the two writes leaves it switched off, not forgotten.
        if !own.apps.iter().any(|one| one == app) {
            own.apps.push(app.to_owned());
            self.keep(&own)?;
        }
        let keys: Vec<&String> = lines
            .iter()
            .filter(|(_, one)| one == app)
            .map(|(key, _)| key)
            .collect();
        match (on, keys.is_empty()) {
            (true, true) => {
                let key = self.free_key(app)?;
                wayfire::write_in(
                    &self.ini,
                    &[(&format!("autostart/{key}"), format!("{LAUNCH}{app}"))],
                )
            }
            (false, false) => keys
                .iter()
                .try_for_each(|key| wayfire::remove_in(&self.ini, "autostart", key)),
            _ => Ok(()),
        }
    }

    /// Takes `app` off the list, and its line out of `wayfire.ini`.
    pub fn remove(&self, app: &str) -> Result<(), String> {
        for (key, one) in self.lines()? {
            if one == app {
                wayfire::remove_in(&self.ini, "autostart", &key)?;
            }
        }
        let mut own = self.own()?;
        own.apps.retain(|one| one != app);
        self.keep(&own)
    }

    /// Our lines in `wayfire.ini`, as (key, app).
    fn lines(&self) -> Result<Vec<(String, String)>, String> {
        let text = read_or_empty(&self.ini)?;
        Ok(Ini::parse(&text)
            .entries()
            .into_iter()
            .filter(|(section, key, _)| section == "autostart" && key.starts_with(OURS))
            .filter_map(|(_, key, value)| {
                let app = value.trim().strip_prefix(LAUNCH)?.trim();
                fit(app).then(|| (key, app.to_owned()))
            })
            .collect())
    }

    /// A key for `app`'s line that no line in `[autostart]` has.
    fn free_key(&self, app: &str) -> Result<String, String> {
        let ini = Ini::parse(&read_or_empty(&self.ini)?);
        let stem: String = app
            .trim_end_matches(".desktop")
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let mut key = format!("{OURS}{stem}");
        let mut next = 2;
        while ini.get("autostart", &key).is_some() {
            key = format!("{OURS}{stem}_{next}");
            next += 1;
        }
        Ok(key)
    }

    fn own(&self) -> Result<Own, String> {
        toml::from_str(&read_or_empty(&self.own)?)
            .map_err(|error| format!("{}: {error}", self.own.display()))
    }

    fn keep(&self, own: &Own) -> Result<(), String> {
        let text = toml::to_string(own).map_err(|error| error.to_string())?;
        if let Some(dir) = self.own.parent() {
            std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
        }
        autark_common::files::write_atomically(&self.own, text.as_bytes())
            .map_err(|error| format!("{}: {error}", self.own.display()))
    }
}

/// A file's text; nothing when it isn't there. One that is there and can't be read is an error.
fn read_or_empty(path: &Path) -> Result<String, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(format!("{} can't be read ({error}).", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INI: &str = "# mine\n[core]\nplugins = autostart \\\n  command\n\n[autostart]\n# the desktop's own\nbar = autark-bar\nnight = autark-nightlight daemon # warm\n\n[command]\nbinding_x = <super> KEY_X\n";

    fn files() -> (tempfile::TempDir, Files) {
        let dir = tempfile::tempdir().unwrap();
        let files = Files {
            ini: dir.path().join("wayfire.ini"),
            own: dir.path().join("autark/startup.toml"),
        };
        std::fs::write(&files.ini, INI).unwrap();
        (dir, files)
    }

    fn ini(files: &Files) -> String {
        std::fs::read_to_string(&files.ini).unwrap()
    }

    fn listed(files: &Files) -> Vec<(String, bool)> {
        files
            .read()
            .unwrap()
            .into_iter()
            .map(|entry| (entry.app, entry.on))
            .collect()
    }

    #[test]
    fn an_app_is_added_switched_off_on_and_removed_leaving_the_rest_as_it_was() {
        let (_dir, files) = files();
        // The desktop's own lines are not apps of ours.
        assert_eq!(listed(&files), []);
        files.add("org.mozilla.firefox.desktop").unwrap();
        files.add("viber.desktop").unwrap();
        let with_both = INI.replace(
            "night = autark-nightlight daemon # warm\n",
            "night = autark-nightlight daemon # warm\nautark_startup_org_mozilla_firefox = autark-launch org.mozilla.firefox.desktop\nautark_startup_viber = autark-launch viber.desktop\n",
        );
        assert_eq!(ini(&files), with_both);
        files.set("org.mozilla.firefox.desktop", false).unwrap();
        assert_eq!(
            ini(&files),
            with_both.replace(
                "autark_startup_org_mozilla_firefox = autark-launch org.mozilla.firefox.desktop\n",
                ""
            )
        );
        // Off, it is remembered, in its place.
        assert_eq!(
            listed(&files),
            [
                ("org.mozilla.firefox.desktop".to_owned(), false),
                ("viber.desktop".to_owned(), true)
            ]
        );
        files.set("org.mozilla.firefox.desktop", true).unwrap();
        assert!(listed(&files)[0].1);
        files.remove("org.mozilla.firefox.desktop").unwrap();
        files.remove("viber.desktop").unwrap();
        assert_eq!(listed(&files), []);
        assert_eq!(ini(&files), INI);
    }

    #[test]
    fn two_apps_whose_names_make_one_key_both_stay() {
        let (_dir, files) = files();
        files.add("a-b.desktop").unwrap();
        files.add("a_b.desktop").unwrap();
        assert_eq!(listed(&files).len(), 2);
        assert!(ini(&files).contains("autark_startup_a_b_2 = autark-launch a_b.desktop"));
    }

    #[test]
    fn a_name_that_would_not_stay_one_word_is_refused() {
        let (_dir, files) = files();
        for bad in [
            "a b.desktop",
            "a;rm.desktop",
            "a#b.desktop",
            "$(x).desktop",
            "-h.desktop",
        ] {
            assert!(!fit(bad), "{bad}");
            assert!(files.add(bad).is_err(), "{bad}");
        }
        assert_eq!(ini(&files), INI);
    }

    #[test]
    fn an_unreadable_wayfire_ini_is_said_and_left_alone() {
        let (_dir, files) = files();
        std::fs::write(&files.ini, [0xff, 0xfe]).unwrap();
        assert!(files.read().is_err());
        assert!(files.add("viber.desktop").is_err());
        assert_eq!(std::fs::read(&files.ini).unwrap(), [0xff, 0xfe]);
    }
}
