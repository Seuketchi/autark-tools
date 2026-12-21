//! Whether root may run a program: the file and every folder above it are root's, and nobody else can write any of
//! them. The only program openvpn is let run is dns-updown, and it's checked this way every time, with no fallback.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// The real path of `path` if root may run it, or why not.
pub fn root_owned(path: &Path) -> Result<PathBuf, String> {
    let real = path
        .canonicalize()
        .map_err(|error| format!("{}: {error}", path.display()))?;
    let meta = std::fs::metadata(&real).map_err(|error| format!("{}: {error}", real.display()))?;
    if !meta.is_file() {
        return Err(format!("{} isn't a file", real.display()));
    }
    check_chain(&real, |at| {
        std::fs::symlink_metadata(at).map(|meta| (meta.uid(), meta.mode()))
    })?;
    Ok(real)
}

/// Checks `real` and every folder above it, given each one's owner and mode: root's, and nobody else may write it.
fn check_chain(
    real: &Path,
    owner_and_mode: impl Fn(&Path) -> std::io::Result<(u32, u32)>,
) -> Result<(), String> {
    for at in real.ancestors() {
        let (uid, mode) =
            owner_and_mode(at).map_err(|error| format!("{}: {error}", at.display()))?;
        if uid != 0 {
            return Err(format!("{} isn't root's", at.display()));
        }
        if mode & 0o022 != 0 {
            return Err(format!("others can write {}", at.display()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_system_program_is_trusted() {
        assert!(root_owned(Path::new("/bin/sh")).is_ok());
    }

    /// A chain of folders where each is root's and 0755 (a file 0755 too), but for the one `bad` names.
    fn chain_with(bad: &'static str, uid: u32, mode: u32) -> Result<(), String> {
        check_chain(Path::new("/usr/libexec/openvpn/dns-updown"), move |at| {
            Ok(if at == Path::new(bad) {
                (uid, mode)
            } else {
                (0, 0o755)
            })
        })
    }

    #[test]
    fn a_writable_or_foreign_folder_above_it_is_refused() {
        assert_eq!(chain_with("/nothing", 0, 0o755), Ok(()));
        for (bad, mode) in [
            ("/usr/libexec", 0o775),
            ("/usr/libexec", 0o757),
            ("/usr", 0o777),
            ("/", 0o1777),
            ("/usr/libexec/openvpn", 0o2775),
            ("/usr/libexec/openvpn/dns-updown", 0o666),
        ] {
            assert_eq!(
                chain_with(bad, 0, mode),
                Err(format!("others can write {bad}")),
                "{bad} {mode:o}"
            );
        }
        assert_eq!(
            chain_with("/usr", 1000, 0o755),
            Err("/usr isn't root's".to_owned())
        );
        // 0644 and 0555 are nobody else's to write, so they're fine.
        assert_eq!(chain_with("/usr/libexec", 0, 0o555), Ok(()));
        assert_eq!(
            chain_with("/usr/libexec/openvpn/dns-updown", 0, 0o644),
            Ok(())
        );
    }

    #[test]
    fn a_users_file_or_a_missing_one_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("dns-updown");
        std::fs::write(&file, "#!/bin/sh\n").unwrap();
        assert!(root_owned(&file).unwrap_err().contains("isn't root's"));
        assert!(root_owned(&dir.path().join("none")).is_err());
        assert!(
            root_owned(Path::new("/usr/bin"))
                .unwrap_err()
                .contains("isn't a file")
        );
    }
}
