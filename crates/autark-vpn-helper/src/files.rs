//! Reading a user's files as root without being led somewhere else. A profile's folder is opened once, as a folder that
//! isn't a link and that the caller owns, and everything in it is opened from that folder one name at a time, never
//! following a link: a link anywhere inside, or a file someone else owns, is refused rather than read. Nothing read here
//! is ever run.

use std::io::Read;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Component, Path};

use rustix::fs::{FileType, Mode, OFlags, Stat};
use rustix::io::Errno;

/// The most a profile, a key or a saved login may hold.
pub const MAX_SIZE: u64 = 1 << 20;

/// What went wrong opening a file; `Missing` apart, as an absent saved login is no error.
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Missing,
    Refused(String),
}

impl Error {
    pub fn into_message(self, what: &str) -> String {
        match self {
            Error::Missing => format!("{what} isn't there"),
            Error::Refused(why) => format!("{what}: {why}"),
        }
    }
}

fn errno(error: Errno) -> Error {
    match error {
        Errno::NOENT => Error::Missing,
        // O_NOFOLLOW on a link answers ELOOP; O_DIRECTORY on a file answers ENOTDIR.
        Errno::LOOP => Error::Refused("it is a link, which isn't followed".to_owned()),
        // …and so does O_DIRECTORY|O_NOFOLLOW on a link to a folder.
        Errno::NOTDIR => {
            Error::Refused("it isn't a folder, or is a link, which isn't followed".to_owned())
        }
        other => Error::Refused(std::io::Error::from(other).to_string()),
    }
}

/// A folder the caller owns, open, so what's in it is found from it and not by its path again.
pub struct Dir {
    fd: OwnedFd,
    uid: u32,
}

fn owned(stat: &Stat, uid: u32) -> Result<(), Error> {
    if stat.st_uid != uid {
        return Err(Error::Refused(
            "it belongs to someone else, so it isn't read".to_owned(),
        ));
    }
    Ok(())
}

const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// A relative path's plain names, or why it isn't one: no `..`, nothing absolute, nothing empty.
pub fn plain_parts(rel: &str) -> Result<Vec<&str>, String> {
    if rel.is_empty() || rel.contains('\0') || rel.starts_with('/') {
        return Err(format!("“{rel}” isn't a file in the profile's folder"));
    }
    let parts: Vec<&str> = rel.split('/').collect();
    if parts
        .iter()
        .any(|part| part.is_empty() || *part == "." || *part == "..")
        || Path::new(rel)
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(format!("“{rel}” isn't a file in the profile's folder"));
    }
    Ok(parts)
}

/// An absolute path's plain form, or why it isn't one: no `..` or `.`, no empty part, and a name at its end.
pub fn plain_absolute(path: &str) -> Result<&str, String> {
    match path.strip_prefix('/') {
        Some(rel) if plain_parts(rel).is_ok() => Ok(path),
        _ => Err(format!("“{path}” isn't a file in the profile's folder")),
    }
}

impl Dir {
    /// Opens `path` as a folder `uid` owns. Its last part must not be a link; the parts above it may be (a home on
    /// another disk often is), as only what's below is trusted to be the caller's.
    pub fn open(path: &Path, uid: u32) -> Result<Dir, Error> {
        let fd =
            rustix::fs::openat(rustix::fs::CWD, path, DIR_FLAGS, Mode::empty()).map_err(errno)?;
        let stat = rustix::fs::fstat(&fd).map_err(errno)?;
        owned(&stat, uid)?;
        Ok(Dir { fd, uid })
    }

    /// Opens `rel` below this folder, a part at a time, never through a link, and every part the caller's.
    fn open_file(&self, rel: &str) -> Result<(OwnedFd, Stat), Error> {
        let parts = plain_parts(rel).map_err(Error::Refused)?;
        let (last, folders) = parts.split_last().expect("plain_parts gives at least one");
        let mut dir: Option<OwnedFd> = None;
        for folder in folders {
            let at = dir.as_ref().unwrap_or(&self.fd);
            let next = rustix::fs::openat(at, *folder, DIR_FLAGS, Mode::empty()).map_err(errno)?;
            owned(&rustix::fs::fstat(&next).map_err(errno)?, self.uid)?;
            dir = Some(next);
        }
        let at = dir.as_ref().unwrap_or(&self.fd);
        // NONBLOCK so a FIFO put here can't hang root; it's refused below as not a file.
        let fd = rustix::fs::openat(
            at,
            *last,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(errno)?;
        let stat = rustix::fs::fstat(&fd).map_err(errno)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
            return Err(Error::Refused("it isn't a plain file".to_owned()));
        }
        owned(&stat, self.uid)?;
        if stat.st_size as u64 > MAX_SIZE {
            return Err(Error::Refused("it is too big for one".to_owned()));
        }
        Ok((fd, stat))
    }

    fn read_fd(fd: OwnedFd) -> Result<Vec<u8>, Error> {
        let mut bytes = Vec::new();
        std::fs::File::from(fd)
            .take(MAX_SIZE + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| Error::Refused(error.to_string()))?;
        if bytes.len() as u64 > MAX_SIZE {
            return Err(Error::Refused("it is too big for one".to_owned()));
        }
        Ok(bytes)
    }

    /// Where `path`, as a profile names a file, is below this folder, which was opened as `folder`: a relative path as
    /// it is, and an absolute one by its name, if it names something directly in this folder by the path it was opened
    /// by or by its real path. Nothing is followed to settle it, so a link can't lead it anywhere; what it names is
    /// read as any other name, never through a link.
    pub fn name_in(&self, folder: &Path, path: &str) -> Result<String, Error> {
        if !path.starts_with('/') {
            return Ok(path.to_owned());
        }
        let outside = || Error::Refused(format!("“{path}” isn't a file in the profile's folder"));
        let (parent, name) = plain_absolute(path)
            .map_err(Error::Refused)?
            .rsplit_once('/')
            .ok_or_else(outside)?;
        let parent = Path::new(parent);
        // The folder as the kernel has it open, links above it resolved.
        let real = std::fs::read_link(format!("/proc/self/fd/{}", self.fd.as_raw_fd())).ok();
        if parent != folder && Some(parent) != real.as_deref() {
            return Err(outside());
        }
        Ok(name.to_owned())
    }

    /// The bytes of `rel`, a file below this folder.
    pub fn read(&self, rel: &str) -> Result<Vec<u8>, Error> {
        let (fd, _) = self.open_file(rel)?;
        Self::read_fd(fd)
    }

    /// The bytes of `rel`, which holds a secret, so it must be readable by its owner alone.
    pub fn read_private(&self, rel: &str) -> Result<Vec<u8>, Error> {
        let (fd, stat) = self.open_file(rel)?;
        if stat.st_mode & 0o077 != 0 {
            return Err(Error::Refused(
                "others can read it; chmod 600 it first".to_owned(),
            ));
        }
        Self::read_fd(fd)
    }

    /// Whether `rel` is a file below this folder that would be read.
    pub fn has(&self, rel: &str) -> bool {
        self.open_file(rel).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn me() -> u32 {
        use std::os::unix::fs::MetadataExt;
        let probe = tempfile::tempdir().unwrap();
        std::fs::metadata(probe.path()).unwrap().uid()
    }

    #[test]
    fn plain_parts_refuse_a_way_out() {
        assert_eq!(plain_parts("ca.crt").unwrap(), ["ca.crt"]);
        assert_eq!(plain_parts("keys/ca.crt").unwrap(), ["keys", "ca.crt"]);
        for bad in [
            "",
            "/etc/shadow",
            "../x",
            "a/../b",
            "a//b",
            "./a",
            "a/",
            "a\0",
        ] {
            assert!(plain_parts(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn reads_files_but_no_link_and_nobody_elses() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("work");
        std::fs::create_dir_all(profile.join("keys")).unwrap();
        std::fs::write(profile.join("work.ovpn"), "client\n").unwrap();
        std::fs::write(profile.join("keys/ca.crt"), "CA").unwrap();
        std::fs::write(root.path().join("outside"), "secret").unwrap();
        symlink(root.path().join("outside"), profile.join("link")).unwrap();
        symlink(root.path(), profile.join("up")).unwrap();

        let dir = Dir::open(&profile, me()).unwrap();
        assert_eq!(dir.read("work.ovpn").unwrap(), b"client\n");
        assert_eq!(dir.read("keys/ca.crt").unwrap(), b"CA");
        assert!(matches!(dir.read("link"), Err(Error::Refused(_))));
        assert!(matches!(dir.read("up/outside"), Err(Error::Refused(_))));
        assert_eq!(dir.read("nothing"), Err(Error::Missing));
        assert!(matches!(dir.read("keys"), Err(Error::Refused(_))));

        // Owned by someone else: this test runs as one user, so ask as another.
        let other = Dir::open(&profile, me() + 1);
        assert!(matches!(other, Err(Error::Refused(_))));
    }

    #[test]
    fn an_absolute_path_is_placed_only_directly_in_the_folder() {
        let root = tempfile::tempdir().unwrap();
        let real = root.path().join("real");
        let profile = real.join("work");
        std::fs::create_dir_all(profile.join("keys")).unwrap();
        std::fs::write(profile.join("ca.pem"), "CA").unwrap();
        std::fs::write(profile.join("keys/key.pem"), "KEY").unwrap();
        std::fs::write(root.path().join("outside"), "secret").unwrap();
        symlink(root.path().join("outside"), profile.join("link.pem")).unwrap();
        // The home is reached through a link, as /home → /var/home is.
        symlink(&real, root.path().join("home")).unwrap();
        let given = root.path().join("home/work");
        let dir = Dir::open(&given, me()).unwrap();
        let at = |path: &Path| path.to_str().unwrap().to_owned();

        // A relative path is as it was; an absolute one, by the folder's given path or its real one, is its name.
        assert_eq!(dir.name_in(&given, "keys/key.pem").unwrap(), "keys/key.pem");
        assert_eq!(
            dir.name_in(&given, &at(&given.join("ca.pem"))).unwrap(),
            "ca.pem"
        );
        assert_eq!(
            dir.name_in(&given, &at(&profile.join("ca.pem"))).unwrap(),
            "ca.pem"
        );
        let name = dir.name_in(&given, &at(&profile.join("ca.pem"))).unwrap();
        assert_eq!(dir.read(&name).unwrap(), b"CA");

        // A link in the folder is placed, but never read through.
        let name = dir.name_in(&given, &at(&profile.join("link.pem"))).unwrap();
        assert!(matches!(dir.read(&name), Err(Error::Refused(_))));

        let outside = "isn't a file in the profile's folder";
        for bad in [
            at(&root.path().join("outside")),
            at(&profile.join("keys/key.pem")),
            at(&profile.join("../work/ca.pem")),
            at(&profile.join("./ca.pem")),
            at(&profile.join("keys/../ca.pem")),
            at(&profile),
            format!("{}/", at(&profile)),
            "/etc/shadow".to_owned(),
            "/".to_owned(),
            "/ca.pem".to_owned(),
        ] {
            match dir.name_in(&given, &bad) {
                Err(Error::Refused(why)) => assert!(why.contains(outside), "{bad}: {why}"),
                other => panic!("{bad}: {other:?}"),
            }
        }
    }

    #[test]
    fn a_linked_profile_folder_is_refused() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("real")).unwrap();
        symlink(root.path().join("real"), root.path().join("work")).unwrap();
        assert!(matches!(
            Dir::open(&root.path().join("work"), me()),
            Err(Error::Refused(_))
        ));
    }

    #[test]
    fn a_file_or_a_folder_inside_that_isnt_the_callers_is_refused() {
        // The folder is opened as it would be for its owner, but the caller is someone else: what's in it belongs to
        // the test's user, so every read must stop at the owner check, the file's own as well as a folder's on the way.
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("keys")).unwrap();
        std::fs::write(root.path().join("work.ovpn"), "client\n").unwrap();
        std::fs::write(root.path().join("keys/ca.crt"), "CA").unwrap();
        let fd =
            rustix::fs::openat(rustix::fs::CWD, root.path(), DIR_FLAGS, Mode::empty()).unwrap();
        let dir = Dir { fd, uid: me() + 1 };
        let someone_elses = Err(Error::Refused(
            "it belongs to someone else, so it isn't read".to_owned(),
        ));
        assert_eq!(dir.read("work.ovpn"), someone_elses);
        assert_eq!(dir.read_private("work.ovpn"), someone_elses);
        assert_eq!(dir.read("keys/ca.crt"), someone_elses);
        assert!(!dir.has("work.ovpn"));
        // And as the owner, the same reads go through.
        let fd =
            rustix::fs::openat(rustix::fs::CWD, root.path(), DIR_FLAGS, Mode::empty()).unwrap();
        let dir = Dir { fd, uid: me() };
        assert_eq!(dir.read("work.ovpn").unwrap(), b"client\n");
        assert_eq!(dir.read("keys/ca.crt").unwrap(), b"CA");
    }

    #[test]
    fn a_secret_must_be_private_and_a_fifo_never_hangs() {
        let root = tempfile::tempdir().unwrap();
        let auth = root.path().join("auth");
        std::fs::write(&auth, "me\npw\n").unwrap();
        std::fs::set_permissions(&auth, std::fs::Permissions::from_mode(0o644)).unwrap();
        let dir = Dir::open(root.path(), me()).unwrap();
        assert!(matches!(dir.read_private("auth"), Err(Error::Refused(_))));
        std::fs::set_permissions(&auth, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(dir.read_private("auth").unwrap(), b"me\npw\n");

        rustix::fs::mknodat(
            rustix::fs::CWD,
            root.path().join("fifo"),
            FileType::Fifo,
            Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
        assert!(matches!(dir.read("fifo"), Err(Error::Refused(_))));
    }
}
