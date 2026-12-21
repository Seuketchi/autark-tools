//! Looking at and deleting trees through directory file descriptors, never through path strings: a folder is opened
//! once (refusing links on the way, and `O_NOFOLLOW` on the last part), and everything under it is reached with
//! `openat`/`statat`/`unlinkat` relative to it, without following links. Swapping a folder for a link while a run is
//! going therefore cannot send a delete anywhere else; the worst it can do is make that delete fail.

#![allow(clippy::unnecessary_cast)] // the fields of `Stat` differ in width between platforms

use std::ffi::{CString, OsStr, OsString};
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;

use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Mode, OFlags, ResolveFlags, Stat, openat, openat2, statat,
    unlinkat,
};

use crate::never;

/// How deep a tree may be before it is left alone.
const MAX_DEPTH: usize = 64;

/// What a directory entry is, from `lstat`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
    Symlink,
    Other,
}

/// One entry of a folder, from `lstat`: the entry itself, never what a link points at.
#[derive(Clone, Debug)]
pub struct Child {
    pub name: OsString,
    pub kind: Kind,
    /// Disk space the entry itself takes.
    pub bytes: u64,
    /// Last change to its content, in seconds since the epoch.
    pub modified: i64,
    pub dev: u64,
    pub ino: u64,
}

/// What is inside a tree.
#[derive(Clone, Debug, Default)]
pub struct Scan {
    /// Disk space of everything in it.
    pub bytes: u64,
    /// The latest change to anything in it, in seconds since the epoch.
    pub newest: i64,
    /// Something in it must not be deleted, or the tree cannot be read all the way: the reason. A tree with a reason is
    /// never deleted.
    pub forbidden: Option<String>,
}

/// A folder opened for reading and for deleting from.
pub struct Root {
    fd: OwnedFd,
    pub dev: u64,
}

fn kind_of(stat: &Stat) -> Kind {
    match FileType::from_raw_mode(stat.st_mode) {
        FileType::RegularFile => Kind::File,
        FileType::Directory => Kind::Dir,
        FileType::Symlink => Kind::Symlink,
        _ => Kind::Other,
    }
}

fn bytes_of(stat: &Stat) -> u64 {
    (stat.st_blocks as u64).saturating_mul(512)
}

fn to_c(name: &OsStr) -> io::Result<CString> {
    CString::new(name.as_bytes()).map_err(|_| io::Error::other("a name with a NUL in it"))
}

/// A kernel without `openat2` (before 5.6) cannot be trusted to keep a descent from crossing a mount or a link, so it is
/// not used for deleting at all.
fn no_openat2(err: rustix::io::Errno) -> io::Error {
    if err == rustix::io::Errno::NOSYS {
        io::Error::other("this kernel has no openat2, which deleting needs")
    } else {
        err.into()
    }
}

/// Opens the folder `name` inside `parent` for a descent: no link on the way, and no crossing into another mount (a
/// bind mount of Documents inside a cache has the same device number, so only the kernel can tell).
fn open_inside(parent: &OwnedFd, name: &CString) -> io::Result<OwnedFd> {
    openat2(
        parent,
        name,
        dir_flags(),
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS
            | ResolveFlags::NO_MAGICLINKS
            | ResolveFlags::NO_XDEV
            | ResolveFlags::BENEATH,
    )
    .map_err(no_openat2)
}

fn dir_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

impl Root {
    /// Opens `path`, which should be canonical. It is an error if any part of it is a link.
    pub fn open(path: &Path) -> io::Result<Root> {
        let fd = openat2(
            CWD,
            path,
            dir_flags(),
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
        )
        .map_err(no_openat2)?;
        let dev = rustix::fs::fstat(&fd)?.st_dev as u64;
        Ok(Root { fd, dev })
    }

    /// The entries of this folder.
    pub fn children(&self) -> io::Result<Vec<Child>> {
        let mut children = Vec::new();
        for entry in Dir::read_from(&self.fd)? {
            let entry = entry?;
            let name = OsStr::from_bytes(entry.file_name().to_bytes());
            if name == "." || name == ".." {
                continue;
            }
            // Gone since the listing: not an error.
            let Ok(stat) = statat(&self.fd, entry.file_name(), AtFlags::SYMLINK_NOFOLLOW) else {
                continue;
            };
            children.push(Child {
                name: name.to_owned(),
                kind: kind_of(&stat),
                bytes: bytes_of(&stat),
                modified: stat.st_mtime as i64,
                dev: stat.st_dev as u64,
                ino: stat.st_ino as u64,
            });
        }
        Ok(children)
    }

    /// Opens a folder inside this one.
    pub fn sub(&self, name: &OsStr) -> io::Result<Root> {
        let fd = open_inside(&self.fd, &to_c(name)?)?;
        let stat = rustix::fs::fstat(&fd)?;
        Ok(Root {
            fd,
            dev: stat.st_dev as u64,
        })
    }

    /// Reads the first bytes of a regular file in this folder.
    pub fn read_start(&self, name: &OsStr, max: usize) -> io::Result<Vec<u8>> {
        use std::io::Read;
        let fd = openat(
            &self.fd,
            to_c(name)?,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
        )?;
        let mut bytes = Vec::new();
        std::fs::File::from(fd)
            .take(max as u64)
            .read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    /// What is in the tree at `name`: its size, its newest change, and whether anything in it is off limits. A tree on
    /// another file system, or too deep, counts as off limits.
    pub fn scan(&self, name: &OsStr) -> io::Result<Scan> {
        let mut scan = Scan::default();
        let stat = statat(&self.fd, to_c(name)?, AtFlags::SYMLINK_NOFOLLOW)?;
        scan.bytes = bytes_of(&stat);
        scan.newest = stat.st_mtime as i64;
        if never::forbidden_name(name) {
            scan.forbidden = Some(format!("{} is not to be deleted", name.to_string_lossy()));
        }
        if kind_of(&stat) == Kind::Dir {
            let dir = self.sub(name)?;
            scan_dir(&dir, self.dev, &mut scan, 0)?;
        }
        Ok(scan)
    }

    /// Deletes the tree at `name`, going by `expected` (device and inode seen when it was listed) if given: a different
    /// one is refused. Nothing is followed: a link is removed as a link, and a mount point inside is refused. A tree that
    /// holds anything off limits is not touched at all. Returns the disk space freed.
    ///
    /// A folder is opened once, checked through that descriptor (`fstat`, then the scan), and emptied through it: it is
    /// never opened again by name, so swapping it after the check changes nothing.
    pub fn remove(&self, name: &OsStr, expected: Option<(u64, u64)>) -> io::Result<u64> {
        let c_name = to_c(name)?;
        if never::forbidden_name(name) {
            return Err(io::Error::other("it is not to be deleted"));
        }
        let stat = statat(&self.fd, &c_name, AtFlags::SYMLINK_NOFOLLOW)?;
        if let Some((dev, ino)) = expected
            && (stat.st_dev as u64, stat.st_ino as u64) != (dev, ino)
        {
            return Err(io::Error::other("it is not the one that was listed"));
        }
        if kind_of(&stat) != Kind::Dir {
            // Removes the entry itself, whatever it is; a link is not followed.
            unlinkat(&self.fd, &c_name, AtFlags::empty())?;
            return Ok(bytes_of(&stat));
        }
        let fd = open_inside(&self.fd, &c_name)?;
        let opened = rustix::fs::fstat(&fd)?;
        if (opened.st_dev, opened.st_ino) != (stat.st_dev, stat.st_ino) {
            return Err(io::Error::other("it changed while it was being opened"));
        }
        let dir = Root {
            fd,
            dev: opened.st_dev as u64,
        };
        // Whatever is in it is looked at through the same descriptor.
        let mut scan = Scan::default();
        scan_dir(&dir, self.dev, &mut scan, 0)?;
        if let Some(reason) = scan.forbidden {
            return Err(io::Error::other(reason));
        }
        let mut freed = bytes_of(&opened);
        empty(&dir.fd, self.dev, &mut freed, 0)?;
        // It is the folder that was emptied that goes, and not another put in its place.
        let now = statat(&self.fd, &c_name, AtFlags::SYMLINK_NOFOLLOW)?;
        if (now.st_dev, now.st_ino) != (opened.st_dev, opened.st_ino) {
            return Err(io::Error::other(
                "it was replaced while it was being emptied",
            ));
        }
        unlinkat(&self.fd, &c_name, AtFlags::REMOVEDIR)?;
        Ok(freed)
    }
}

fn scan_dir(dir: &Root, dev: u64, scan: &mut Scan, depth: usize) -> io::Result<()> {
    if depth >= MAX_DEPTH {
        scan.forbidden = Some("it is nested too deeply".into());
        return Ok(());
    }
    if dir.dev != dev {
        scan.forbidden = Some("it crosses into another file system".into());
        return Ok(());
    }
    for child in dir.children()? {
        scan.bytes = scan.bytes.saturating_add(child.bytes);
        scan.newest = scan.newest.max(child.modified);
        if never::forbidden_name(&child.name) {
            scan.forbidden = Some(format!("it holds {}", child.name.to_string_lossy()));
        }
        if child.kind == Kind::Dir {
            scan_dir(&dir.sub(&child.name)?, dev, scan, depth + 1)?;
        }
    }
    Ok(())
}

/// Empties the folder `dir`, which was opened with [`open_inside`] and checked. A folder that cannot be written to (a
/// read-only tree such as Go's module cache) is made writable by its owner first.
fn empty(dir: &OwnedFd, dev: u64, freed: &mut u64, depth: usize) -> io::Result<()> {
    let original = rustix::fs::fstat(dir)?.st_mode & 0o7777;
    let result = empty_inner(dir, dev, freed, depth);
    // A folder that is left standing keeps the permissions it had.
    if result.is_err() {
        let _ = rustix::fs::fchmod(dir, Mode::from_raw_mode(original));
    }
    result
}

fn empty_inner(dir: &OwnedFd, dev: u64, freed: &mut u64, depth: usize) -> io::Result<()> {
    if depth >= MAX_DEPTH {
        return Err(io::Error::other("it is nested too deeply"));
    }
    let mode = rustix::fs::fstat(dir)?.st_mode;
    if mode & 0o700 != 0o700 {
        // Not ours to change is an error that the removal below reports.
        let _ = rustix::fs::fchmod(dir, Mode::from_raw_mode((mode & 0o7777) | 0o700));
    }
    // The names first: the folder changes as they go.
    let mut names = Vec::new();
    for entry in Dir::read_from(dir)? {
        let entry = entry?;
        let bytes = entry.file_name().to_bytes();
        if bytes != b"." && bytes != b".." {
            names.push(entry.file_name().to_owned());
        }
    }
    for name in names {
        if never::forbidden_name(&OsString::from_vec(name.to_bytes().to_vec())) {
            return Err(io::Error::other("it now holds something off limits"));
        }
        let stat = statat(dir, &name, AtFlags::SYMLINK_NOFOLLOW)?;
        if kind_of(&stat) != Kind::Dir {
            unlinkat(dir, &name, AtFlags::empty())?;
            *freed = freed.saturating_add(bytes_of(&stat));
            continue;
        }
        if stat.st_dev as u64 != dev {
            return Err(io::Error::other("it crosses into another file system"));
        }
        let child = open_inside(dir, &name)?;
        let opened = rustix::fs::fstat(&child)?;
        if (opened.st_dev, opened.st_ino) != (stat.st_dev, stat.st_ino) {
            return Err(io::Error::other("it changed while it was being opened"));
        }
        empty(&child, dev, freed, depth + 1)?;
        unlinkat(dir, &name, AtFlags::REMOVEDIR)?;
        *freed = freed.saturating_add(bytes_of(&opened));
    }
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::path::PathBuf;

    /// A folder of its own under the build folder, removed at the end.
    pub struct Temp(pub PathBuf);

    impl Temp {
        pub fn new(name: &str) -> Self {
            static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target")
                .join(format!("reclaim-{name}-{}-{count}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(std::fs::canonicalize(path).unwrap())
        }

        pub fn write(&self, path: &str, bytes: usize) -> PathBuf {
            let full = self.0.join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(&full, vec![b'x'; bytes]).unwrap();
            full
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_tree_is_scanned_and_removed() {
        let temp = Temp::new("tree");
        temp.write("cache/a/b/file", 5000);
        temp.write("cache/a/c", 100);
        temp.write("keep", 10);
        let root = Root::open(&temp.0).unwrap();
        let scan = root.scan(OsStr::new("cache")).unwrap();
        assert!(scan.bytes >= 5000 && scan.forbidden.is_none());
        let freed = root.remove(OsStr::new("cache"), None).unwrap();
        assert!(freed >= 5000);
        assert!(!temp.0.join("cache").exists());
        assert!(temp.0.join("keep").exists());
    }

    #[test]
    fn a_tree_with_a_git_folder_in_it_is_not_touched() {
        let temp = Temp::new("git");
        temp.write("clone/src/main.rs", 10);
        temp.write("clone/.git/HEAD", 10);
        let root = Root::open(&temp.0).unwrap();
        assert!(root.scan(OsStr::new("clone")).unwrap().forbidden.is_some());
        assert!(root.remove(OsStr::new("clone"), None).is_err());
        assert!(temp.0.join("clone/src/main.rs").exists());
        assert!(temp.0.join("clone/.git/HEAD").exists());
    }

    #[test]
    fn a_link_is_removed_as_a_link_and_never_followed() {
        let temp = Temp::new("link");
        let outside = Temp::new("link-outside");
        outside.write("precious", 10);
        temp.write("cache/file", 10);
        std::os::unix::fs::symlink(&outside.0, temp.0.join("cache/escape")).unwrap();
        std::os::unix::fs::symlink(&outside.0, temp.0.join("direct")).unwrap();
        let root = Root::open(&temp.0).unwrap();
        root.remove(OsStr::new("cache"), None).unwrap();
        root.remove(OsStr::new("direct"), None).unwrap();
        assert!(!temp.0.join("cache").exists());
        assert!(!temp.0.join("direct").exists());
        assert!(outside.0.join("precious").exists());
    }

    #[test]
    fn a_folder_swapped_for_a_link_is_not_followed() {
        let temp = Temp::new("swap");
        let outside = Temp::new("swap-outside");
        outside.write("precious", 10);
        std::os::unix::fs::symlink(&outside.0, temp.0.join("link")).unwrap();
        // Opening the link as a folder is refused...
        assert!(Root::open(&temp.0.join("link")).is_err());
        // ...and so is a path with a link in the middle.
        assert!(Root::open(&temp.0.join("link/inner")).is_err());
        assert!(outside.0.join("precious").exists());
    }

    #[test]
    fn a_different_inode_than_the_listed_one_is_refused() {
        let temp = Temp::new("ident");
        temp.write("a/file", 10);
        let root = Root::open(&temp.0).unwrap();
        let listed = root
            .children()
            .unwrap()
            .into_iter()
            .find(|child| child.name == "a")
            .unwrap();
        assert!(
            root.remove(OsStr::new("a"), Some((listed.dev, listed.ino + 1)))
                .is_err()
        );
        assert!(temp.0.join("a/file").exists());
        assert!(
            root.remove(OsStr::new("a"), Some((listed.dev, listed.ino)))
                .is_ok()
        );
    }

    #[test]
    fn the_newest_change_inside_a_tree_counts() {
        let temp = Temp::new("newest");
        let file = temp.write("cache/deep/file", 10);
        let root = Root::open(&temp.0).unwrap();
        let scan = root.scan(OsStr::new("cache")).unwrap();
        let modified = std::fs::metadata(&file)
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        assert!(scan.newest >= modified);
    }

    #[test]
    fn a_read_only_tree_like_gos_module_cache_can_be_removed() {
        use std::os::unix::fs::PermissionsExt;
        let temp = Temp::new("readonly");
        temp.write("mod/pkg@v1/file.go", 10);
        temp.write("mod/pkg@v1/sub/other.go", 10);
        for dir in ["mod/pkg@v1/sub", "mod/pkg@v1", "mod"] {
            std::fs::set_permissions(temp.0.join(dir), std::fs::Permissions::from_mode(0o555))
                .unwrap();
        }
        let root = Root::open(&temp.0).unwrap();
        root.remove(OsStr::new("mod"), None).unwrap();
        assert!(!temp.0.join("mod").exists());
    }

    const BIND_CHILD: &str = "AUTARK_RECLAIM_TEST_BIND_CHILD";

    /// A bind mount has the device number of the file system it is made of, so the device check cannot see it. This
    /// binds a folder inside the one being removed, in a namespace of its own, and checks that nothing in it is touched.
    #[test]
    fn a_bind_mount_inside_a_tree_is_not_entered() {
        let temp = Temp::new("bind");
        temp.write("precious/file", 10);
        std::fs::create_dir_all(temp.0.join("cache/mnt")).unwrap();
        temp.write("cache/own", 10);
        let script = format!(
            "mount --bind '{0}/precious' '{0}/cache/mnt' && exec '{1}' --exact fsx::tests::bind_child --nocapture --test-threads=1",
            temp.0.display(),
            std::env::current_exe().unwrap().display()
        );
        let out = std::process::Command::new("unshare")
            .args(["--user", "--map-root-user", "--mount", "sh", "-c", &script])
            .env(BIND_CHILD, temp.0.display().to_string())
            .output();
        let Ok(out) = out else {
            eprintln!("no unshare: the bind mount test is skipped");
            return;
        };
        let text = String::from_utf8_lossy(&out.stdout).to_string()
            + &String::from_utf8_lossy(&out.stderr);
        if !out.status.success() && !text.contains("bind_child") {
            // User namespaces are not allowed here.
            eprintln!("cannot make a mount namespace: {text}");
            return;
        }
        assert!(out.status.success() && text.contains("1 passed"), "{text}");
        assert!(temp.0.join("precious/file").exists());
    }

    #[test]
    fn bind_child() {
        let Some(base) = std::env::var_os(BIND_CHILD) else {
            return;
        };
        let base = PathBuf::from(base);
        let root = Root::open(&base).unwrap();
        // The tree holds a mount point: it is refused whole, before anything in it goes.
        assert!(root.scan(OsStr::new("cache")).is_err());
        assert!(root.remove(OsStr::new("cache"), None).is_err());
        assert!(base.join("precious/file").exists());
        assert!(base.join("cache/mnt/file").exists());
        assert!(base.join("cache/own").exists());
    }

    #[test]
    fn a_folder_left_standing_after_a_failed_delete_keeps_its_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let temp = Temp::new("restore");
        temp.write("tree/.git", 1);
        std::fs::set_permissions(temp.0.join("tree"), std::fs::Permissions::from_mode(0o555))
            .unwrap();
        let root = Root::open(&temp.0).unwrap();
        let fd = open_inside(&root.fd, &CString::new("tree").unwrap()).unwrap();
        // Something off limits turns up as it is being emptied, so it stops.
        let mut freed = 0;
        assert!(empty(&fd, root.dev, &mut freed, 0).is_err());
        let mode = std::fs::metadata(temp.0.join("tree"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        std::fs::set_permissions(temp.0.join("tree"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        assert_eq!(mode, 0o555);
    }
}
