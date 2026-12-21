//! Config files: `$XDG_CONFIG_HOME/autark/<name>.toml` overrides `/etc/autark/<name>.toml`.

use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;

/// Loads `<name>.toml` from the user's config, then the system's, falling back to defaults.
/// A file that fails to parse is skipped, so a typo never stops the desktop starting, and the owner is told
/// which file and line (see [`tell`]).
pub fn load<T: DeserializeOwned + Default>(name: &str) -> T {
    load_telling(&paths(name), tell)
}

/// Loads the first of `paths` that is there and parses, falling back to defaults: [`load`] with the files named.
/// A file that can't be used is only logged.
pub fn load_from<T: DeserializeOwned + Default>(paths: &[PathBuf]) -> T {
    load_telling(paths, |broken| eprintln!("{broken}"))
}

fn load_telling<T: DeserializeOwned + Default>(paths: &[PathBuf], told: impl Fn(&Broken)) -> T {
    for path in paths {
        match parse_file(path) {
            Ok(Some(config)) => return config,
            Ok(None) => {}
            Err(broken) => told(&broken),
        }
    }
    T::default()
}

/// A config file that is there but can't be used, and why: the line and the mistake when it doesn't parse.
#[derive(Clone, Debug, PartialEq)]
pub struct Broken {
    pub path: PathBuf,
    pub reason: String,
}

impl std::fmt::Display for Broken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.reason)
    }
}

/// Reads one file: `Ok(None)` when it isn't there, an error when it is there but can't be read or parsed.
/// Keeping those two apart is what stops a typo being taken for "no file" and saved over.
pub fn parse_file<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, Broken> {
    let broken = |reason: String| Broken {
        path: path.to_owned(),
        reason,
    };
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(broken(error.to_string())),
    };
    toml::from_str(&text)
        .map(Some)
        .map_err(|error| broken(reason(&text, &error)))
}

/// "line 3: expected …", from a parse error.
fn reason(text: &str, error: &toml::de::Error) -> String {
    let message = error.message().trim_end();
    match error.span() {
        Some(span) => {
            let line = text[..span.start.min(text.len())].matches('\n').count() + 1;
            format!("line {line}: {message}")
        }
        None => message.to_owned(),
    }
}

/// Tells the owner, with a notification, that a config file can't be used and that defaults stand in for it, so a
/// mistake doesn't go unseen. Every tool reading the file would say so; each version of a broken file is told once,
/// by whichever tool reads it first.
pub fn tell(broken: &Broken) {
    eprintln!("{broken}");
    if !first_to_tell(broken) {
        return;
    }
    let name = broken
        .path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let title = format!("{name} has a mistake");
    let body = format!(
        "{}\n{}\nAutark uses its defaults for it until it is fixed.",
        broken.path.display(),
        broken.reason
    );
    let shown = std::process::Command::new("notify-send")
        .args(["--app-name=Autark", "--icon=dialog-warning", &title, &body])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    // Waited for on the side, so the tool neither stalls nor leaves a zombie behind.
    if let Ok(mut child) = shown {
        std::thread::spawn(move || child.wait());
    }
}

/// Whether this is the first time this version of the file is told: a mark per path, size and time in the
/// runtime folder, made with `O_EXCL` so two tools starting together don't both tell.
fn first_to_tell(broken: &Broken) -> bool {
    use std::hash::{Hash, Hasher};
    use std::os::unix::fs::MetadataExt;

    let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") else {
        return true;
    };
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    broken.path.hash(&mut hasher);
    if let Ok(metadata) = std::fs::metadata(&broken.path) {
        (metadata.len(), metadata.mtime(), metadata.mtime_nsec()).hash(&mut hasher);
    }
    let folder = PathBuf::from(runtime).join("autark/told");
    let _ = std::fs::create_dir_all(&folder);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(folder.join(format!("{:016x}", hasher.finish())))
        .is_ok()
}

/// The user's file, then the system's.
pub fn paths(name: &str) -> Vec<PathBuf> {
    let file = format!("{name}.toml");
    let user = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")));
    user.map(|dir| dir.join("autark").join(&file))
        .into_iter()
        .chain([PathBuf::from("/etc/autark").join(&file)])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Default, PartialEq, serde::Deserialize)]
    struct Power {
        sleep: i64,
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("autark-config-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_missing_file_and_a_broken_one_are_told_apart_and_the_line_is_given() {
        let dir = folder("broken");
        let file = dir.join("power.toml");
        assert_eq!(parse_file::<Power>(&file), Ok(None));
        std::fs::write(&file, "# mine\nsleep = 5\n").unwrap();
        assert_eq!(parse_file(&file), Ok(Some(Power { sleep: 5 })));

        std::fs::write(&file, "# mine\nsleep = 5\nname = \"open\n").unwrap();
        let broken = parse_file::<Power>(&file).unwrap_err();
        assert_eq!(broken.path, file);
        assert!(broken.reason.starts_with("line 3: "), "{broken}");

        // Bytes that aren't text are broken too, not missing.
        std::fs::write(&file, b"sleep = \xff\n").unwrap();
        assert!(parse_file::<Power>(&file).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_broken_file_is_reported_and_the_next_one_is_used() {
        let dir = folder("next");
        let (user, system) = (dir.join("user.toml"), dir.join("system.toml"));
        std::fs::write(&user, "sleep = = 5\n").unwrap();
        std::fs::write(&system, "sleep = 7\n").unwrap();
        let told = std::cell::RefCell::new(Vec::new());
        let power: Power = load_telling(&[user.clone(), system], |broken| {
            told.borrow_mut().push(broken.clone())
        });
        assert_eq!(power, Power { sleep: 7 });
        let told = told.into_inner();
        assert_eq!(told.len(), 1);
        assert_eq!(told[0].path, user);
        assert!(told[0].reason.starts_with("line 1: "), "{}", told[0]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
