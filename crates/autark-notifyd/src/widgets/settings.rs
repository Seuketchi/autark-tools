//! What Edit widgets changes, kept in `$XDG_STATE_HOME/autark/widgets.toml` since the config
//! files are yours to write, not ours. Settings' "Show widgets on the desktop" writes it too, so
//! it's watched.

use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use autark_common::files::{locked, write_atomically};
use serde::{Deserialize, Serialize};
use toml_edit::{DocumentMut, InlineTable, Item, Value};

use super::grid::{self, Place};

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Settings {
    /// Widgets switched off, by key.
    pub hidden: Vec<String>,
    /// Shows the widgets. With a Manor card among them, or the clock, that has the wall read every minute for as
    /// long as the desktop is up.
    pub desktop: bool,
    pub weather: bool,
    /// Where each widget goes. A hidden one keeps its place here and is not drawn.
    pub layout: Vec<Place>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            hidden: Vec::new(),
            desktop: false,
            weather: false,
            layout: grid::first_layout(),
        }
    }
}

impl Settings {
    pub fn shows(&self, kind: &str) -> bool {
        !self.hidden.iter().any(|hidden| hidden == kind)
    }

    /// The widgets are on, and this one has a place and is not hidden.
    pub fn on_desktop(&self, kind: &str) -> bool {
        self.desktop && self.shows(kind) && self.layout.iter().any(|place| place.kind == kind)
    }

    pub fn load() -> Self {
        Self::load_from(&file())
    }

    fn load_from(path: &Path) -> Self {
        match read(path) {
            Ok((settings, _)) => settings,
            Err(err) => {
                eprintln!("notifyd: {}: {err}", path.display());
                Self::default()
            }
        }
    }

    /// Changes this struct's own keys in the file and leaves the rest of it as it is. A file that cannot be read is
    /// left alone: writing over it would lose every choice in it.
    fn save_to(&self, path: &Path) -> io::Result<()> {
        let (there, mut document) = read(path)?;
        let layout = layout_value(&self.layout, document.get("layout"));
        let mut changed = false;
        let mut set = |key: &str, same: bool, new: Value| {
            if same && document.contains_key(key) {
                return;
            }
            changed = true;
            let mut item = Item::Value(new);
            // A comment at the end of the line stays.
            if let (Some(new), Some(old)) = (
                item.as_value_mut(),
                document.get(key).and_then(Item::as_value),
            ) {
                *new.decor_mut() = old.decor().clone();
            }
            document[key] = item;
        };
        let hidden: toml_edit::Array = self.hidden.iter().map(String::as_str).collect();
        set("hidden", there.hidden == self.hidden, hidden.into());
        set(
            "desktop",
            there.desktop == self.desktop,
            self.desktop.into(),
        );
        set(
            "weather",
            there.weather == self.weather,
            self.weather.into(),
        );
        set("layout", there.layout == self.layout, layout);
        if !changed {
            return Ok(());
        }
        path.parent().map_or(Ok(()), std::fs::create_dir_all)?;
        write_atomically(path, document.to_string().as_bytes())
    }
}

/// How long a write of `widgets.toml` waits for another program that is writing it.
const TURN: Duration = Duration::from_secs(2);

/// What the thread that reads and writes `widgets.toml` remembers from one job to the next.
#[derive(Clone, Default)]
pub struct Keeper(Arc<Mutex<Behind>>);

/// Set while the last choice did not reach the file, with what the file last said before it: None where it could not
/// be read.
type Behind = Option<Option<Settings>>;

/// What a job on the file brings back.
#[derive(Debug)]
pub struct Kept {
    /// The choices to show; None to go on showing what is shown.
    pub show: Option<Settings>,
    /// The file is behind what is shown.
    pub unsaved: bool,
}

impl Keeper {
    /// `change` made to what the file at `path` says now and written there, so that a choice someone else has just
    /// written is not put back. It is made to `shown`, what was on screen when it was chosen, only where the file
    /// cannot be read, or the last choice did not reach it and it still says what it did then: the choices not yet
    /// saved are tried again with it.
    pub fn change(&self, path: &Path, shown: Settings, change: impl Fn(&mut Settings)) -> Kept {
        let mut behind = self.behind();
        let mut settings = shown;
        // What the file said, for a choice that does not reach it.
        let mut seen = behind.clone().flatten();
        let saved = locked(path, TURN, || {
            if let Ok((there, _)) = read(path) {
                if behind.as_ref().and_then(Option::as_ref) != Some(&there) {
                    settings = there.clone();
                }
                seen = Some(there);
            }
            change(&mut settings);
            settings.save_to(path)
        });
        // With no turn at the file nothing was run.
        let saved = saved.unwrap_or_else(|err| {
            if behind.is_none() {
                // Only a file that says what is shown is known to be what the screen's choices are made to.
                let there = read(path).ok().map(|(there, _)| there);
                seen = there.filter(|there| *there == settings);
            }
            change(&mut settings);
            Err(err)
        });
        *behind = match saved {
            Ok(()) => None,
            Err(err) => {
                eprintln!("notifyd: saving {}: {err}", path.display());
                Some(seen)
            }
        };
        Kept {
            show: Some(settings),
            unsaved: behind.is_some(),
        }
    }

    /// Tries a choice that did not reach the file once more, `shown` being what is on screen. With none such, the
    /// file is only looked at.
    pub fn retry(&self, path: &Path, shown: Settings) -> Kept {
        if self.behind().is_none() {
            return self.look(path);
        }
        self.change(path, shown, |_| {})
    }

    /// What the file says after something changed it. One that cannot be read takes nothing off the screen, and one
    /// that still says what it did when a choice could not be written undoes nothing.
    pub fn look(&self, path: &Path) -> Kept {
        let mut behind = self.behind();
        let show = match read(path) {
            Err(err) => {
                eprintln!("notifyd: {}: {err}", path.display());
                None
            }
            Ok((there, _)) if behind.as_ref() == Some(&Some(there.clone())) => None,
            Ok((there, _)) => {
                *behind = None;
                Some(there)
            }
        };
        Kept {
            show,
            unsaved: behind.is_some(),
        }
    }

    fn behind(&self) -> MutexGuard<'_, Behind> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The layout as one inline array, so that an emptied one is still written down. A key of an entry that is not
/// ours stays with its widget.
fn layout_value(layout: &[Place], old: Option<&Item>) -> Value {
    let mut before: Vec<InlineTable> = match old {
        Some(Item::Value(Value::Array(array))) => array
            .iter()
            .filter_map(Value::as_inline_table)
            .cloned()
            .collect(),
        Some(Item::ArrayOfTables(tables)) => tables
            .iter()
            .map(|table| table.clone().into_inline_table())
            .collect(),
        _ => Vec::new(),
    };
    let mut array = toml_edit::Array::new();
    for place in layout {
        let at = before.iter().position(|table| {
            table.get("kind").and_then(Value::as_str) == Some(place.kind.as_str())
        });
        let mut table = at.map_or_else(InlineTable::new, |at| before.remove(at));
        table.insert("kind", place.kind.as_str().into());
        table.insert("size", place.size.key().into());
        table.insert("column", i64::from(place.column).into());
        table.insert("row", i64::from(place.row).into());
        table.fmt();
        let mut value = Value::InlineTable(table);
        value.decor_mut().set_prefix("\n    ");
        array.push_formatted(value);
    }
    array.set_trailing_comma(true);
    array.set_trailing("\n");
    array.into()
}

/// What the file says, and the file itself to change. No file says the defaults; a file that cannot be opened, is no
/// TOML, or has a value of the wrong kind is an error.
fn read(path: &Path) -> io::Result<(Settings, DocumentMut)> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err),
    };
    let invalid = |err: String| io::Error::new(io::ErrorKind::InvalidData, err);
    let settings = toml::from_str(&text).map_err(|err| invalid(err.to_string()))?;
    let document = text
        .parse()
        .map_err(|err: toml_edit::TomlError| invalid(err.to_string()))?;
    Ok((settings, document))
}

/// Once, for someone who has no layout yet: the widgets on, with the first one. What was hidden stays hidden.
pub fn upgrade() {
    let path = file();
    if let Err(err) = upgrade_at(&path) {
        eprintln!("notifyd: {}: {err}", path.display());
    }
}

fn upgrade_at(path: &Path) -> io::Result<()> {
    locked(path, TURN, || {
        let (mut settings, document) = read(path)?;
        // The layout is the mark that this was done: a layout, even an emptied one, is someone's own.
        if document.contains_key("layout") {
            return Ok(());
        }
        keep_old(path)?;
        settings.desktop = true;
        settings.save_to(path)
    })?
}

/// Copies the file as it was before the upgrade to `widgets.toml.before-layout`. A copy already there stays as it is.
fn keep_old(path: &Path) -> io::Result<()> {
    let old = match std::fs::read(path) {
        Ok(old) => old,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    let mut kept = path.as_os_str().to_owned();
    kept.push(".before-layout");
    match File::create_new(&kept) {
        Ok(mut file) => file
            .write_all(&old)
            .and_then(|()| file.sync_all())
            // Half a copy would pass for the whole one from then on. Failing to remove it changes nothing here.
            .inspect_err(|_| drop(std::fs::remove_file(&kept))),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(err) => Err(err),
    }
}

pub fn file() -> PathBuf {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/state"));
    state.join("autark/widgets.toml")
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::widgets::grid::Size;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("notifyd-widgets-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("widgets.toml")
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    /// As notifyd wrote it before there was a layout.
    const OLD: &str = "hidden = [\"battery\", \"manor-meal\"]\ndesktop = false\nweather = true\n";

    #[test]
    fn an_old_file_keeps_every_choice_and_the_widgets_come_on() {
        let path = scratch("old");
        std::fs::write(&path, OLD).unwrap();
        upgrade_at(&path).unwrap();
        let settings = Settings::load_from(&path);
        assert_eq!(settings.hidden, ["battery", "manor-meal"]);
        assert!(!settings.shows("battery") && !settings.shows("manor-meal"));
        assert!(settings.weather);
        assert!(settings.desktop);
        assert_eq!(settings.layout, grid::first_layout());
        // The layout is written down, not only assumed.
        assert!(read(&path).contains("layout"));
    }

    #[test]
    fn someone_with_no_file_gets_the_widgets_on_with_the_weather_off() {
        let path = scratch("none").with_file_name("state/autark/widgets.toml");
        upgrade_at(&path).unwrap();
        let settings = Settings::load_from(&path);
        assert!(settings.desktop && !settings.weather && settings.hidden.is_empty());
        assert!(read(&path).contains("layout"));
    }

    #[test]
    fn the_widgets_are_turned_on_once() {
        let path = scratch("once");
        std::fs::write(&path, OLD).unwrap();
        upgrade_at(&path).unwrap();
        let mut settings = Settings::load_from(&path);
        settings.desktop = false;
        settings.save_to(&path).unwrap();
        let before = read(&path);
        upgrade_at(&path).unwrap();
        assert_eq!(read(&path), before);
        assert!(!Settings::load_from(&path).desktop);
    }

    #[test]
    fn a_choice_made_elsewhere_just_before_is_not_put_back() {
        let path = scratch("elsewhere");
        upgrade_at(&path).unwrap();
        let known = Settings::load_from(&path);
        // Settings switches the widgets off, and the watch has not told us yet.
        let mut theirs = known.clone();
        theirs.desktop = false;
        theirs.save_to(&path).unwrap();
        let now = Keeper::default()
            .change(&path, known, |settings| settings.hidden.push("note".into()))
            .show
            .unwrap();
        assert!(!now.desktop && now.hidden == ["note"]);
        assert_eq!(Settings::load_from(&path), now);
    }

    #[test]
    fn a_choice_over_an_unreadable_file_holds_without_writing_it() {
        let path = scratch("elsewhere-bad");
        std::fs::write(&path, "desktop = \"yes\"\n").unwrap();
        let known = Settings {
            weather: true,
            ..Settings::default()
        };
        let keeper = Keeper::default();
        let kept = keeper.change(&path, known, |settings| settings.desktop = true);
        let now = kept.show.unwrap();
        assert!(now.desktop && now.weather);
        assert!(kept.unsaved);
        assert_eq!(read(&path), "desktop = \"yes\"\n");
        // And what the file says then, which is nothing that can be read, takes nothing off the screen.
        let kept = keeper.look(&path);
        assert!(kept.show.is_none() && kept.unsaved, "{kept:?}");
    }

    /// A folder that takes no new file, as a full disk takes none.
    fn shut(path: &Path, shut: bool) {
        let mode = if shut { 0o500 } else { 0o700 };
        let folder = path.parent().unwrap();
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    fn widgets_on(path: &Path) -> Settings {
        upgrade_at(path).unwrap();
        Settings::load_from(path)
    }

    #[test]
    fn a_choice_that_could_not_be_saved_is_what_the_next_one_is_made_to() {
        let path = scratch("full");
        let shown = widgets_on(&path);
        let before = read(&path);
        let keeper = Keeper::default();
        shut(&path, true);
        let first = keeper.change(&path, shown, |settings| settings.weather = true);
        assert!(first.unsaved);
        let second = keeper.change(&path, first.show.unwrap(), |settings| {
            settings.hidden.push("battery".into());
        });
        let now = second.show.unwrap();
        assert!(second.unsaved && now.weather && now.hidden == ["battery"]);
        assert_eq!(read(&path), before);
        // Tried again with the next, which takes the earlier ones with it.
        shut(&path, false);
        let third = keeper.change(&path, now, |settings| settings.hidden.push("note".into()));
        assert!(!third.unsaved);
        let saved = Settings::load_from(&path);
        assert!(saved.weather && saved.hidden == ["battery", "note"]);
        assert_eq!(third.show, Some(saved));
    }

    #[test]
    fn the_file_saying_what_it_said_undoes_no_unsaved_choice() {
        let path = scratch("said");
        let shown = widgets_on(&path);
        let keeper = Keeper::default();
        shut(&path, true);
        keeper.change(&path, shown, |settings| settings.weather = true);
        let kept = keeper.look(&path);
        assert!(kept.show.is_none() && kept.unsaved, "{kept:?}");
        // Someone else writes it: their file is the choices from then on.
        shut(&path, false);
        let mut theirs = Settings::load_from(&path);
        theirs.hidden.push("clock".into());
        theirs.save_to(&path).unwrap();
        let kept = keeper.look(&path);
        assert!(!kept.unsaved);
        assert_eq!(kept.show, Some(theirs));
    }

    /// An arrow key, as far as the file goes: the first widget one place on.
    fn arrow(settings: &mut Settings) {
        settings.layout[0].column += 1;
    }

    #[test]
    fn a_file_that_could_not_be_read_before_is_what_the_next_choice_is_made_to() {
        let path = scratch("was-shut");
        let mut theirs = widgets_on(&path);
        theirs.layout.truncate(3);
        theirs.save_to(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        // So the screen shows the defaults, ten widgets, and edit mode turns them on.
        let keeper = Keeper::default();
        let on = keeper.change(&path, Settings::default(), |settings| {
            settings.desktop = true
        });
        assert!(on.unsaved);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let moved = keeper.change(&path, on.show.unwrap(), arrow);
        let saved = Settings::load_from(&path);
        arrow(&mut theirs);
        assert_eq!(saved, theirs);
        assert_eq!(moved.show, Some(theirs));
        assert!(!moved.unsaved);
    }

    #[test]
    fn what_another_wrote_since_a_choice_failed_is_not_written_over_from_the_screen() {
        let path = scratch("since");
        let mut shown = widgets_on(&path);
        shown.weather = true;
        shown.save_to(&path).unwrap();
        let keeper = Keeper::default();
        shut(&path, true);
        let first = keeper.change(&path, shown, arrow);
        assert!(first.unsaved);
        shut(&path, false);
        // The weather is switched off, and the next arrow comes before the watch says so.
        let mut theirs = Settings::load_from(&path);
        theirs.weather = false;
        theirs.save_to(&path).unwrap();
        let next = keeper.change(&path, first.show.unwrap(), arrow);
        let saved = Settings::load_from(&path);
        arrow(&mut theirs);
        assert_eq!(saved, theirs);
        assert_eq!(next.show, Some(theirs));
    }

    #[test]
    fn an_unsaved_choice_is_tried_once_more_when_asked() {
        let path = scratch("again");
        let shown = widgets_on(&path);
        let keeper = Keeper::default();
        shut(&path, true);
        let first = keeper.change(&path, shown, arrow);
        let now = first.show.unwrap();
        // Still shut: still unsaved, and still shown.
        let still = keeper.retry(&path, now.clone());
        assert!(still.unsaved && still.show.as_ref() == Some(&now));
        shut(&path, false);
        let tried = keeper.retry(&path, now.clone());
        assert!(!tried.unsaved);
        assert_eq!(Settings::load_from(&path), now);
        // With nothing unsaved there is nothing to write: the file is only looked at.
        let mut theirs = now.clone();
        theirs.desktop = false;
        theirs.save_to(&path).unwrap();
        assert_eq!(keeper.retry(&path, now).show, Some(theirs.clone()));
        assert_eq!(Settings::load_from(&path), theirs);
    }

    /// Another writer is part way through: its read is done, its write is not.
    fn writing(path: &Path, change: fn(&mut Settings)) -> std::thread::JoinHandle<()> {
        let (began, beginning) = std::sync::mpsc::channel();
        let path = path.to_owned();
        let writer = std::thread::spawn(move || {
            locked(&path, Duration::from_secs(5), || {
                let mut settings = Settings::load_from(&path);
                began.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(200));
                change(&mut settings);
                settings.save_to(&path).unwrap();
            })
            .unwrap();
        });
        beginning.recv().unwrap();
        writer
    }

    #[test]
    fn a_choice_waits_for_another_writer_of_the_file() {
        let path = scratch("turns");
        let shown = widgets_on(&path);
        let writer = writing(&path, |settings| settings.weather = true);
        Keeper::default().change(&path, shown, |settings| settings.hidden.push("note".into()));
        writer.join().unwrap();
        let saved = Settings::load_from(&path);
        assert!(saved.weather && saved.hidden == ["note"], "{saved:?}");
    }

    #[test]
    fn the_upgrade_waits_for_another_writer_of_the_file() {
        let path = scratch("turns-upgrade");
        std::fs::write(&path, OLD).unwrap();
        let (began, beginning) = std::sync::mpsc::channel();
        let theirs = path.clone();
        let writer = std::thread::spawn(move || {
            locked(&theirs, Duration::from_secs(5), || {
                began.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(200));
                std::fs::write(&theirs, "hidden = [\"note\"]\ndesktop = false\n").unwrap();
            })
            .unwrap();
        });
        beginning.recv().unwrap();
        upgrade_at(&path).unwrap();
        writer.join().unwrap();
        // It upgraded what they wrote, not what was there before.
        let saved = Settings::load_from(&path);
        assert!(saved.desktop && saved.hidden == ["note"], "{saved:?}");
        assert!(read(&path).contains("layout"));
    }

    /// Where the upgrade keeps the file as it was.
    fn before_layout(path: &Path) -> PathBuf {
        path.with_file_name("widgets.toml.before-layout")
    }

    #[test]
    fn the_file_from_before_the_upgrade_is_kept() {
        let path = scratch("kept");
        std::fs::write(&path, OLD).unwrap();
        upgrade_at(&path).unwrap();
        assert_eq!(read(&before_layout(&path)), OLD);
    }

    #[test]
    fn a_kept_copy_is_never_written_over() {
        let path = scratch("kept-once");
        std::fs::write(&path, OLD).unwrap();
        std::fs::write(before_layout(&path), "hidden = []\n").unwrap();
        upgrade_at(&path).unwrap();
        assert_eq!(read(&before_layout(&path)), "hidden = []\n");
        assert!(Settings::load_from(&path).desktop);
    }

    #[test]
    fn nothing_is_kept_where_nothing_is_upgraded() {
        let none = scratch("kept-none");
        upgrade_at(&none).unwrap();
        assert!(!before_layout(&none).exists());
        let bad = scratch("kept-bad");
        std::fs::write(&bad, "desktop = \"yes\"\n").unwrap();
        assert!(upgrade_at(&bad).is_err());
        assert!(!before_layout(&bad).exists());
    }

    #[test]
    fn writing_keeps_every_key() {
        let path = scratch("keys");
        std::fs::write(
            &path,
            "# mine\nfuture = 3\ndesktop = false # for now\nlayout = [{ kind = \"clock\", size = \"small\", column = 4, row = 1, tint = \"red\" }, { kind = \"moon\", size = \"medium\", column = 0, row = 0 }]\n\n[later]\nx = 1\n",
        )
        .unwrap();
        upgrade_at(&path).unwrap();
        // It already had a layout, so nothing is turned on.
        assert!(!Settings::load_from(&path).desktop);
        let mut settings = Settings::load_from(&path);
        settings.desktop = true;
        settings.weather = true;
        settings.layout[0].column = 6;
        settings.save_to(&path).unwrap();
        let text = read(&path);
        for kept in [
            "# mine",
            "future = 3",
            "# for now",
            "tint = \"red\"",
            "moon",
            "[later]",
            "x = 1",
        ] {
            assert!(text.contains(kept), "lost {kept:?}:\n{text}");
        }
        assert_eq!(Settings::load_from(&path), settings);
    }

    #[test]
    fn a_smaller_screen_never_rewrites_a_saved_place() {
        let path = scratch("small");
        upgrade_at(&path).unwrap();
        let mut settings = Settings::load_from(&path);
        let drawn = grid::fit(&settings.layout, 6, 4);
        assert_ne!(drawn, settings.layout);
        // A choice made while that screen is the one in use.
        settings.weather = true;
        settings.save_to(&path).unwrap();
        assert_eq!(Settings::load_from(&path).layout, grid::first_layout());
    }

    #[test]
    fn an_emptied_desktop_stays_empty() {
        let path = scratch("empty");
        upgrade_at(&path).unwrap();
        let mut settings = Settings::load_from(&path);
        settings.layout.clear();
        settings.save_to(&path).unwrap();
        upgrade_at(&path).unwrap();
        assert!(Settings::load_from(&path).layout.is_empty());
    }

    #[test]
    fn a_layout_written_as_tables_is_read_and_kept() {
        let path = scratch("tables");
        std::fs::write(
            &path,
            "desktop = true\n\n[[layout]]\nkind = \"note\"\nsize = \"large\"\ncolumn = 3\nrow = 0\ntint = 1\n",
        )
        .unwrap();
        let mut settings = Settings::load_from(&path);
        assert_eq!(settings.layout[0].size, Size::Large);
        settings.layout[0].row = 2;
        settings.save_to(&path).unwrap();
        assert!(read(&path).contains("tint = 1"), "{}", read(&path));
        assert_eq!(Settings::load_from(&path), settings);
    }

    #[test]
    fn an_unreadable_file_is_never_written_over() {
        let bad: [(&str, &[u8]); 4] = [
            ("half", b"hidden = [\"battery\""),
            ("type", b"desktop = \"yes\"\nhidden = [\"battery\"]\n"),
            (
                "size",
                b"layout = [{ kind = \"clock\", size = \"huge\", column = 0, row = 0 }]\n",
            ),
            ("bytes", b"hidden = [\"\xff\"]\n"),
        ];
        for (name, bytes) in bad {
            let path = scratch(name);
            std::fs::write(&path, bytes).unwrap();
            assert!(upgrade_at(&path).is_err(), "{name}: upgraded");
            assert!(Settings::default().save_to(&path).is_err(), "{name}: saved");
            assert_eq!(std::fs::read(&path).unwrap(), bytes, "{name}");
            // Nothing comes on by itself over a file we cannot read.
            assert!(!Settings::load_from(&path).desktop, "{name}");
        }
        // One we may not open: a rename over it would still work.
        let path = scratch("shut");
        std::fs::write(&path, OLD).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        assert!(upgrade_at(&path).is_err());
        assert!(Settings::default().save_to(&path).is_err());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(read(&path), OLD);
    }
}
