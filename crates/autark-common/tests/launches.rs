//! Every app is started past the graphics switch: outside `launch` no crate hands one to GIO or `xdg-open` itself, or
//! builds a request by name that leaves the switch unread.

use std::path::{Path, PathBuf};

/// What starts an app without reading its switch.
const PAST_THE_SWITCH: [&str; 7] = [
    "launch_default_for_uri",
    "launch_uris",
    "UriLauncher",
    "FileLauncher",
    "app.launch(",
    "\"xdg-open\"",
    "Request::program",
];

/// The files that may: the launching itself, and the accounts sign-in page, which is not yet moved.
const ALLOWED: [&str; 4] = [
    "autark-common/src/launch.rs",
    "autark-common/src/graphics.rs",
    "autark-common/src/bin/autark-launch.rs",
    "autark-accounts/src/server.rs",
];

/// Open in Terminal, which sets the card itself: it spawns the command and takes no scope.
const PREPARED: (&str, &str) = (
    "autark-files/src/open.rs",
    "Request::program([&terminal.program])",
);

fn sources(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            found.push(path);
        }
    }
}

#[test]
fn no_crate_starts_an_app_past_the_graphics_switch() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    for entry in std::fs::read_dir(&crates).unwrap().flatten() {
        sources(&entry.path().join("src"), &mut files);
    }
    assert!(files.len() > 100, "the sources were not found");
    let mut past = Vec::new();
    for file in files {
        let name = file.strip_prefix(&crates).unwrap().to_string_lossy();
        if ALLOWED.contains(&name.as_ref()) {
            continue;
        }
        let text = std::fs::read_to_string(&file).unwrap();
        for (at, line) in text.lines().enumerate() {
            let line = line.trim_start();
            if !line.starts_with("//")
                && !(name == PREPARED.0 && line.contains(PREPARED.1))
                && PAST_THE_SWITCH.iter().any(|one| line.contains(one))
            {
                past.push(format!("{name}:{}: {line}", at + 1));
            }
        }
    }
    past.sort();
    assert!(past.is_empty(), "past the switch:\n{}", past.join("\n"));
}
