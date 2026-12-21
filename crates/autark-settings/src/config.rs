//! The tools' own config files, `~/.config/autark/<name>.toml`, edited in place: comments, order and keys
//! Settings doesn't know about all stay. The first change copies `/etc/autark/<name>.toml` across, since the
//! user's file replaces the system's rather than adding to it.

use std::path::{Path, PathBuf};

use toml_edit::{DocumentMut, Item, Table, TableLike, Value};

pub fn path(name: &str) -> PathBuf {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
        });
    config.join("autark").join(format!("{name}.toml"))
}

/// The file Settings would edit: the user's, else the system's, else nothing.
pub fn read(name: &str) -> DocumentMut {
    let user = std::fs::read_to_string(path(name));
    let text = user
        .or_else(|_| std::fs::read_to_string(format!("/etc/autark/{name}.toml")))
        .unwrap_or_default();
    text.parse().unwrap_or_default()
}

/// A tool's own state, `$XDG_STATE_HOME/autark/<name>.toml`, for the few settings a tool keeps there
/// (the widgets on the desktop).
pub fn state_path(name: &str) -> PathBuf {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/state"));
    state.join("autark").join(format!("{name}.toml"))
}

pub fn read_path(path: &Path) -> DocumentMut {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .parse()
        .unwrap_or_default()
}

fn find<'a>(document: &'a DocumentMut, key: &str) -> Option<&'a Item> {
    let mut item = document.as_item();
    for part in key.split('.') {
        item = item.get(part)?;
    }
    Some(item)
}

pub fn get_bool(document: &DocumentMut, key: &str) -> Option<bool> {
    find(document, key)?.as_bool()
}

pub fn get_int(document: &DocumentMut, key: &str) -> Option<i64> {
    find(document, key)?.as_integer()
}

pub fn get_float(document: &DocumentMut, key: &str) -> Option<f64> {
    let item = find(document, key)?;
    item.as_float()
        .or_else(|| item.as_integer().map(|value| value as f64))
}

pub fn get_str(document: &DocumentMut, key: &str) -> Option<String> {
    find(document, key)?.as_str().map(str::to_owned)
}

/// Sets `key` (dotted for tables, `night.from`) to `value`, keeping the rest of the file as it is. A table written
/// inline (`battery = { screen_off = 2, sleep = 5 }`) is changed in place, so its other keys stay.
pub fn set_in(document: &mut DocumentMut, key: &str, value: impl Into<Value>) {
    let mut parts: Vec<&str> = key.split('.').collect();
    let Some(last) = parts.pop() else { return };
    let mut table: &mut dyn TableLike = document.as_table_mut();
    for part in parts {
        if table.get(part).and_then(Item::as_table_like).is_none() {
            let mut new = Table::new();
            new.set_implicit(true);
            table.insert(part, Item::Table(new));
        }
        let Some(next) = table.get_mut(part).and_then(Item::as_table_like_mut) else {
            return;
        };
        table = next;
    }
    match table.get_mut(last).and_then(Item::as_value_mut) {
        // Keep the comment after the old value.
        Some(old) => {
            let decor = old.decor().clone();
            *old = value.into();
            *old.decor_mut() = decor;
        }
        None => {
            table.insert(last, Item::Value(value.into()));
        }
    }
}

pub fn remove_in(document: &mut DocumentMut, key: &str) {
    let mut parts: Vec<&str> = key.split('.').collect();
    let Some(last) = parts.pop() else { return };
    let mut table: &mut dyn TableLike = document.as_table_mut();
    for part in parts {
        let Some(next) = table.get_mut(part).and_then(Item::as_table_like_mut) else {
            return;
        };
        table = next;
    }
    table.remove(last);
}

pub fn write(name: &str, document: &DocumentMut) -> Result<(), String> {
    write_path(&path(name), document)
}

pub fn write_path(path: &Path, document: &DocumentMut) -> Result<(), String> {
    // A file that doesn't parse reads as empty, so writing the change over it would wipe what the user has
    // there. Leave it alone and say why; they fix the file (or delete it) and the change goes through.
    check_parses(path)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    autark_common::files::write_atomically(path, document.to_string().as_bytes())
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// Ok if `path` is missing or parses as TOML; otherwise the error to show, with the line it stopped at.
fn check_parses(path: &Path) -> Result<(), String> {
    match std::fs::read_to_string(path) {
        Ok(text) => text.parse::<DocumentMut>().map(|_| ()).map_err(|error| {
            format!(
                "{} isn't valid TOML, so it was left as it is. Fix it, then try again.\n{}",
                path.display(),
                error.to_string().trim_end()
            )
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// The file to change: the user's, else the system's, else an empty one. One that exists but doesn't parse is
/// an error, never an empty file, so a change can't be built on top of nothing.
fn load(user: &Path, system: &Path) -> Result<DocumentMut, String> {
    let (path, text) = match std::fs::read_to_string(user) {
        Ok(text) => (user, text),
        Err(_) => match std::fs::read_to_string(system) {
            Ok(text) => (system, text),
            Err(_) => return Ok(DocumentMut::new()),
        },
    };
    text.parse().map_err(|error: toml_edit::TomlError| {
        format!(
            "{} isn't valid TOML, so it was left as it is. Fix it, then try again.\n{}",
            path.display(),
            error.to_string().trim_end()
        )
    })
}

/// The config files with a mistake in them, as lines to show: Settings reads such a file as empty and won't save
/// over it, and the tools use their defaults, so the owner has to be told. Looks at the user's `autark` folder
/// and at `wayfire.ini`.
pub fn problems() -> Vec<String> {
    let folder = path("theme")
        .parent()
        .map(Path::to_owned)
        .unwrap_or_default();
    problems_in(&folder, &crate::wayfire::ini_path())
}

/// "power.toml has a mistake on line 2: …", or `None` when it parses (or is gone).
fn mistake(file: &Path) -> Option<String> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => return Some(format!("{} can't be read: {error}.", file.display())),
    };
    let error = text.parse::<DocumentMut>().err()?;
    let line = error
        .span()
        .map(|span| text[..span.start.min(text.len())].matches('\n').count() + 1);
    let at = line
        .map(|line| format!(" on line {line}"))
        .unwrap_or_default();
    Some(format!(
        "{} has a mistake{at}: {}. Until it is fixed, what is shown here are the defaults and changes to it aren't saved.",
        file.display(),
        error.message().trim_end().trim_end_matches('.')
    ))
}

fn problems_in(folder: &Path, ini: &Path) -> Vec<String> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "toml")
        })
        .collect();
    files.sort();
    let mut problems: Vec<String> = files.iter().filter_map(|file| mistake(file)).collect();
    match std::fs::read_to_string(ini) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => problems.push(format!(
            "{} can't be read ({error}), so keyboard, mouse and shortcut changes can't be saved.",
            ini.display()
        )),
        _ => {}
    }
    problems
}

/// Reads, changes and writes one file. A file that doesn't parse stays as it is and the error comes back.
pub fn edit(name: &str, change: impl FnOnce(&mut DocumentMut)) -> Result<(), String> {
    let mut document = load(&path(name), Path::new(&format!("/etc/autark/{name}.toml")))?;
    change(&mut document);
    write(name, &document)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_keep_comments_and_unknown_keys() {
        let mut document: DocumentMut = "# my dock\nsize = 48 # px\nmine = \"kept\"\n"
            .parse()
            .unwrap();
        set_in(&mut document, "size", 56);
        set_in(&mut document, "magnify", false);
        set_in(&mut document, "night.from", "22:00");
        assert_eq!(get_int(&document, "size"), Some(56));
        assert_eq!(get_str(&document, "night.from").as_deref(), Some("22:00"));
        let text = document.to_string();
        assert!(
            text.starts_with("# my dock\nsize = 56 # px\nmine = \"kept\"\nmagnify = false\n"),
            "{text}"
        );
        assert!(text.contains("[night]\nfrom = \"22:00\""), "{text}");
        remove_in(&mut document, "magnify");
        assert_eq!(get_bool(&document, "magnify"), None);
    }

    #[test]
    fn a_table_written_inline_keeps_its_other_keys() {
        let mut document: DocumentMut = "battery = { screen_off = 2, sleep = 5 } # short\n"
            .parse()
            .unwrap();
        set_in(&mut document, "battery.screen_off", 3);
        assert_eq!(get_int(&document, "battery.screen_off"), Some(3));
        assert_eq!(get_int(&document, "battery.sleep"), Some(5));
        set_in(&mut document, "battery.dim", true);
        remove_in(&mut document, "battery.sleep");
        assert_eq!(
            document.to_string(),
            "battery = { screen_off = 3, dim = true } # short\n"
        );
    }

    #[test]
    fn broken_files_are_listed_with_their_line() {
        let dir = folder("problems");
        std::fs::write(dir.join("dock.toml"), "size = 48\n").unwrap();
        std::fs::write(dir.join("power.toml"), "[battery]\nsleep = \"5\n").unwrap();
        std::fs::write(dir.join("notes.txt"), "not = = toml").unwrap();
        let ini = dir.join("wayfire.ini");
        assert_eq!(problems_in(&dir, &ini).len(), 1);
        let problem = &problems_in(&dir, &ini)[0];
        assert!(
            problem.contains("power.toml") && problem.contains("line 2"),
            "{problem}"
        );

        std::fs::write(&ini, b"[core]\nplugins = caf\xe9\n").unwrap();
        let problems = problems_in(&dir, &ini);
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems[1].contains("wayfire.ini"), "{problems:?}");
    }

    /// A fresh folder for one test.
    fn folder(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("autark-settings-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_file_that_does_not_parse_is_left_as_it_is_and_the_error_says_why() {
        let dir = folder("broken-write");
        let file = dir.join("theme.toml");
        let broken = "# mine\naccent = \"sage\"\nlook = = frost\n";
        std::fs::write(&file, broken).unwrap();

        // What the panes do: read (a broken file reads as empty), change, write.
        let mut document = read_path(&file);
        set_in(&mut document, "blur", false);
        let error = write_path(&file, &document).unwrap_err();

        assert_eq!(std::fs::read_to_string(&file).unwrap(), broken);
        assert!(error.contains("theme.toml"), "{error}");
        assert!(error.contains("line 3"), "{error}");
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["theme.toml"], "left behind: {names:?}");
    }

    #[test]
    fn an_edit_starts_from_the_users_file_else_the_systems_and_never_from_a_broken_one() {
        let dir = folder("load");
        let (user, system) = (dir.join("user.toml"), dir.join("system.toml"));
        assert_eq!(load(&user, &system).unwrap().to_string(), "");

        std::fs::write(&system, "size = 48\n").unwrap();
        assert_eq!(get_int(&load(&user, &system).unwrap(), "size"), Some(48));

        std::fs::write(&user, "size = 56\n").unwrap();
        assert_eq!(get_int(&load(&user, &system).unwrap(), "size"), Some(56));

        // The user's broken file isn't passed over for the system's good one: the next write would replace it.
        std::fs::write(&user, "size = = 56\n").unwrap();
        let error = load(&user, &system).unwrap_err();
        assert!(error.contains("user.toml"), "{error}");

        // Nor is a broken system file read as nothing, when there is no user file.
        std::fs::remove_file(&user).unwrap();
        std::fs::write(&system, "size = = 48\n").unwrap();
        assert!(load(&user, &system).unwrap_err().contains("system.toml"));
    }

    #[test]
    fn a_missing_file_is_made_and_a_good_one_is_changed() {
        let dir = folder("good-write");
        let file = dir.join("autark").join("theme.toml");
        let mut document = read_path(&file);
        set_in(&mut document, "blur", false);
        write_path(&file, &document).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "blur = false\n");

        let mut document = read_path(&file);
        set_in(&mut document, "look", "frost");
        write_path(&file, &document).unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "blur = false\nlook = \"frost\"\n"
        );
    }
}
