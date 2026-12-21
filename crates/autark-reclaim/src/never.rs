//! What is never deleted, whatever a contract says. These rules are in the code, not in the contract files, so that a
//! contract (or a typo in one) cannot take them away.

use std::ffi::OsStr;
use std::path::{Component, Path};

/// Under the home folder, these and everything in them are the owner's own.
pub const HOME_FOLDERS: [&str; 10] = [
    "Documents",
    "Pictures",
    "Music",
    "Videos",
    "Desktop",
    ".ssh",
    ".gnupg",
    ".local/share/keyrings",
    ".password-store",
    ".config/autark",
];

/// A folder or file with one of these names is never removed, nor is anything that holds one, at any depth: a git
/// repository's history, keys, keyrings, password stores.
pub const NAMES: [&str; 6] = [
    ".git",
    ".ssh",
    ".gnupg",
    ".password-store",
    "keyrings",
    "keyring",
];

/// Whether something named `name`, found while walking a tree, is one of [`NAMES`].
pub fn forbidden_name(name: &OsStr) -> bool {
    NAMES.iter().any(|never| name == *never)
}

/// The owner's folders that `~/.config/user-dirs.dirs` names (`XDG_DOCUMENTS_DIR="$HOME/Papers"`), for people whose
/// Documents has another name or has moved. Downloads is left out: it is offered, with a confirm, not protected.
pub fn user_dirs(home: &Path, text: &str) -> Vec<std::path::PathBuf> {
    const KEPT: [&str; 7] = [
        "DOCUMENTS",
        "PICTURES",
        "MUSIC",
        "VIDEOS",
        "DESKTOP",
        "TEMPLATES",
        "PUBLICSHARE",
    ];
    let mut dirs = Vec::new();
    for line in text.lines() {
        let Some((key, value)) = line.trim().split_once('=') else {
            continue;
        };
        let Some(name) = key
            .strip_prefix("XDG_")
            .and_then(|key| key.strip_suffix("_DIR"))
        else {
            continue;
        };
        if !KEPT.contains(&name) {
            continue;
        }
        let value = value.trim().trim_matches('"');
        let path = match value.strip_prefix("$HOME") {
            Some(rest) => home.join(rest.trim_start_matches('/')),
            None => std::path::PathBuf::from(value),
        };
        // `$HOME/` alone means the folder is switched off.
        if path.is_absolute() && path != home && path.starts_with(home) {
            // As it is, and as it resolves if it is a link.
            if let Ok(real) = std::fs::canonicalize(&path)
                && real != path
            {
                dirs.push(real);
            }
            dirs.push(path);
        }
    }
    dirs
}

/// Why `path` (absolute and canonical, with no links in it) may not be deleted or deleted from, or `None`.
///
/// Refused: anything not strictly inside `home`; `home` itself and anything that holds it; [`HOME_FOLDERS`] and
/// anything in them or holding them; any path with a [`NAMES`] component.
pub fn refuse(home: &Path, path: &Path) -> Option<&'static str> {
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return Some("not an absolute path");
    }
    if home.starts_with(path) {
        return Some("it is the home folder or holds it");
    }
    let Ok(inside) = path.strip_prefix(home) else {
        return Some("it is outside the home folder");
    };
    if inside
        .components()
        .any(|part| matches!(part, Component::Normal(name) if forbidden_name(name)))
    {
        return Some("it holds keys or a git repository");
    }
    for never in HOME_FOLDERS {
        let never = home.join(never);
        if path.starts_with(&never) || never.starts_with(path) {
            return Some("it is one of the owner's own folders");
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "/home/ada";

    fn refused(path: &str) -> bool {
        refuse(Path::new(HOME), Path::new(path)).is_some()
    }

    #[test]
    fn the_owners_own_things_are_refused() {
        for path in [
            "/home/ada",
            "/home",
            "/",
            "/home/ada/Documents",
            "/home/ada/Documents/thesis/draft.odt",
            "/home/ada/Pictures",
            "/home/ada/Music/a.flac",
            "/home/ada/Videos",
            "/home/ada/Desktop/x",
            "/home/ada/.ssh",
            "/home/ada/.ssh/id_ed25519",
            "/home/ada/.gnupg/private-keys-v1.d",
            "/home/ada/.local/share/keyrings/login.keyring",
            "/home/ada/.local/share/keyrings",
            "/home/ada/.password-store/mail.gpg",
            "/home/ada/.config/autark/power.toml",
        ] {
            assert!(refused(path), "{path}");
        }
    }

    #[test]
    fn what_holds_one_of_them_is_refused_too() {
        // Deleting `.local/share` would take the keyrings with it.
        assert!(refused("/home/ada/.local/share"));
        assert!(refused("/home/ada/.local"));
        assert!(refused("/home/ada/.config"));
    }

    #[test]
    fn git_repositories_and_keys_anywhere_are_refused() {
        assert!(refused("/home/ada/.cache/clone/.git"));
        assert!(refused("/home/ada/.cache/clone/.git/objects/ab"));
        assert!(refused("/home/ada/.cache/x/.ssh/id_rsa"));
    }

    #[test]
    fn things_outside_home_are_refused() {
        assert!(refused("/etc/passwd"));
        assert!(refused("/home/other/.cache/x"));
        assert!(refused("/home/ada2/.cache/x"));
        assert!(refused("/var/cache/pacman"));
        assert!(refused("relative/path"));
        assert!(refused("/home/ada/.cache/../.ssh"));
    }

    #[test]
    fn moved_and_renamed_user_folders_are_read() {
        let text = "# comment\nXDG_DESKTOP_DIR=\"$HOME/Skrivbord\"\nXDG_DOCUMENTS_DIR=\"$HOME/Papers/Work\"\n\
                    XDG_DOWNLOAD_DIR=\"$HOME/Hämtat\"\nXDG_MUSIC_DIR=\"$HOME/\"\nXDG_VIDEOS_DIR=\"/mnt/video\"\n\
                    XDG_PICTURES_DIR=\"/home/ada/Bilder\"\n";
        let dirs = user_dirs(Path::new(HOME), text);
        assert_eq!(
            dirs,
            [
                Path::new("/home/ada/Skrivbord"),
                Path::new("/home/ada/Papers/Work"),
                Path::new("/home/ada/Bilder"),
            ]
        );
    }

    #[test]
    fn caches_are_allowed() {
        for path in [
            "/home/ada/.cache",
            "/home/ada/.cache/mozilla/firefox",
            "/home/ada/Downloads/old.iso",
            "/home/ada/.cargo/registry/cache",
            "/home/ada/.local/share/Trash/files/a",
            "/home/ada/.local/state/autark/old.log",
        ] {
            assert!(!refused(path), "{path}");
        }
    }
}
