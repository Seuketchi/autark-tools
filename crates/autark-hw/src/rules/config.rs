//! `automations.toml`, in `~/.config/autark` or `/etc/autark`: a switch for each rule and the numbers it goes by. A key
//! left out, or one that doesn't read, takes its default. Flat `key = value` lines, read and edited line by line, so a
//! switch turned on the page leaves the rest of the file as it was.
//!
//! ```toml
//! boost = true          # Cooler Boost when hot
//! cooler = true         # keep the CPU cooler
//! keyboard_idle = true  # keyboard light off when locked or idle
//! background = true     # slow background work
//! boost_on = 88         # degrees, averaged over 30 seconds
//! boost_off = 75        # degrees, for 3 minutes
//! ceiling = 90          # degrees the CPU cap holds it under
//! idle_minutes = 2
//! ```

use std::io;
use std::path::PathBuf;
use std::str::FromStr;

use super::Rule;

/// The switches the engine goes by, and its numbers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub boost: bool,
    pub cooler: bool,
    pub keyboard_idle: bool,
    pub background: bool,
    pub boost_on: u8,
    pub boost_off: u8,
    pub ceiling: u8,
    pub idle_minutes: u8,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            boost: true,
            cooler: true,
            keyboard_idle: true,
            background: true,
            boost_on: 88,
            boost_off: 75,
            ceiling: 90,
            idle_minutes: 2,
        }
    }
}

impl Config {
    pub fn from_text(text: &str) -> Self {
        let was = Self::default();
        let mut config = Self {
            boost: read(text, "boost", was.boost),
            cooler: read(text, "cooler", was.cooler),
            keyboard_idle: read(text, "keyboard_idle", was.keyboard_idle),
            background: read(text, "background", was.background),
            boost_on: read(text, "boost_on", was.boost_on).clamp(60, 95),
            boost_off: read(text, "boost_off", was.boost_off),
            ceiling: read(text, "ceiling", was.ceiling).clamp(70, 95),
            idle_minutes: read(text, "idle_minutes", was.idle_minutes).clamp(1, 60),
        };
        // Off has to be under on, or the fans would go on and off without end.
        config.boost_off = config.boost_off.clamp(40, config.boost_on - 5);
        config
    }

    pub fn load() -> Self {
        Self::load_from(&autark_common::config::paths("automations"))
    }

    /// What the first of `paths` that reads says, else the defaults.
    pub fn load_from(paths: &[PathBuf]) -> Self {
        first(paths).map_or_else(Self::default, |text| Self::from_text(&text))
    }
}

fn first(paths: &[PathBuf]) -> Option<String> {
    paths
        .iter()
        .find_map(|path| std::fs::read_to_string(path).ok())
}

/// A line's key and value, and the comment after them.
fn entry(line: &str) -> Option<(&str, &str, Option<&str>)> {
    let (code, comment) = match line.find('#') {
        Some(at) => (&line[..at], Some(&line[at..])),
        None => (line, None),
    };
    let (key, value) = code.split_once('=')?;
    Some((key.trim(), value.trim(), comment))
}

/// What the last line that sets `key` gives it, or `otherwise` if none does or it doesn't read.
fn read<T: FromStr>(text: &str, key: &str, otherwise: T) -> T {
    text.lines()
        .rev()
        .filter_map(entry)
        .find(|entry| entry.0 == key)
        .and_then(|entry| entry.1.parse().ok())
        .unwrap_or(otherwise)
}

/// Whether `rule`'s switch is on: in the first of `paths` (those of [`Rule::file`]) that reads. Every switch is on until
/// it is turned off.
pub fn load_switch(paths: &[PathBuf], rule: Rule) -> bool {
    first(paths).is_none_or(|text| read(&text, rule.key(), true))
}

/// Turns `rule`'s switch in the first of `paths`, the person's own file. It starts from whichever of them is read now, so
/// that nothing the system's file says is lost.
pub fn save_switch(paths: &[PathBuf], rule: Rule, on: bool) -> io::Result<()> {
    let mine = paths.first().ok_or(io::ErrorKind::NotFound)?;
    let mut old = String::new();
    for path in paths {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                old = text;
                break;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            // Something is there that can't be read: writing over it would lose it.
            Err(error) => return Err(error),
        }
    }
    let line = format!("{} = {on}", rule.key());
    let mut found = false;
    let mut new: String = old
        .lines()
        .map(|was| match entry(was) {
            Some((key, _, comment)) if key == rule.key() => {
                found = true;
                comment.map_or(format!("{line}\n"), |comment| format!("{line} {comment}\n"))
            }
            _ => format!("{was}\n"),
        })
        .collect();
    if !found {
        new.push_str(&line);
        new.push('\n');
    }
    if let Some(folder) = mine.parent() {
        std::fs::create_dir_all(folder)?;
    }
    autark_common::files::write_atomically(mine, new.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_left_empty_is_the_defaults() {
        let config = Config::from_text("");
        assert!(config.boost && config.cooler && config.keyboard_idle && config.background);
        assert_eq!(
            (config.boost_on, config.boost_off, config.ceiling, config.idle_minutes),
            (88, 75, 90, 2)
        );
    }

    #[test]
    fn each_key_is_read_and_one_that_does_not_read_keeps_its_default() {
        let config = Config::from_text(
            "# mine\nboost = false\ncooler=false # no\nkeyboard_idle = off\n  background = false\n\
             boost_on = 85\nboost_off = 70\nceiling = warm\nidle_minutes = 5\nsomething = else\n",
        );
        assert_eq!(
            config,
            Config {
                boost: false,
                cooler: false,
                background: false,
                boost_on: 85,
                boost_off: 70,
                idle_minutes: 5,
                ..Config::default()
            }
        );
    }

    #[test]
    fn numbers_are_kept_where_a_typo_cannot_make_them_silly() {
        let low = Config::from_text("boost_on = 3\nboost_off = 1\nceiling = 0\nidle_minutes = 0\n");
        assert_eq!(
            (low.boost_on, low.boost_off, low.ceiling, low.idle_minutes),
            (60, 40, 70, 1)
        );
        let high = Config::from_text("boost_on = 200\nboost_off = 200\nceiling = 200\nidle_minutes = 200\n");
        assert_eq!(
            (high.boost_on, high.boost_off, high.ceiling, high.idle_minutes),
            (95, 90, 95, 60)
        );
    }

    fn folder(name: &str) -> PathBuf {
        let folder =
            std::env::temp_dir().join(format!("autark-hw-rules-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn a_switch_turned_leaves_the_rest_of_the_file_as_it_was() {
        let folder = folder("switch");
        let paths = [folder.join("mine/automations.toml"), folder.join("system.toml")];
        assert!(load_switch(&paths, Rule::Boost));

        // The person has no file of their own yet: the system's is where it starts.
        std::fs::write(&paths[1], "boost_on = 85\nboost = true # loud\ncooler = false").unwrap();
        assert!(!load_switch(&paths, Rule::Cooler));
        save_switch(&paths, Rule::Boost, false).unwrap();
        assert_eq!(
            std::fs::read_to_string(&paths[0]).unwrap(),
            "boost_on = 85\nboost = false # loud\ncooler = false\n"
        );
        assert!(!load_switch(&paths, Rule::Boost));
        assert_eq!(Config::load_from(&paths).boost_on, 85);

        // A switch the file doesn't name yet goes at its end; a comment that names it isn't it.
        std::fs::write(&paths[0], "# background = false\nboost_on = 80\n").unwrap();
        assert!(load_switch(&paths, Rule::Background));
        save_switch(&paths, Rule::Background, false).unwrap();
        assert_eq!(
            std::fs::read_to_string(&paths[0]).unwrap(),
            "# background = false\nboost_on = 80\nbackground = false\n"
        );
        save_switch(&paths, Rule::Background, true).unwrap();
        assert!(load_switch(&paths, Rule::Background));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_switch_that_cannot_be_read_is_never_written_over() {
        let folder = folder("unreadable");
        // A file that is there but isn't text.
        let paths = [folder.join("automations.toml")];
        std::fs::write(&paths[0], [0xff, 0xfe]).unwrap();
        assert!(save_switch(&paths, Rule::Boost, false).is_err());
        assert_eq!(std::fs::read(&paths[0]).unwrap(), [0xff, 0xfe]);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
