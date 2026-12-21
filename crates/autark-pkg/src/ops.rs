//! Installing from a verified archive and removing, with the file lists keeping both clean: an upgrade or
//! rollback removes what the old build had and the new one doesn't. Files are replaced by rename, so a running
//! program keeps its old copy. A changed file in /etc is never overwritten or removed: the package's version goes
//! beside it as `.autark-new`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use crate::archive::{self, Entry, EntryKind};
use crate::build::is_root;
use crate::config::Config;
use crate::db::{self, Db, Installed, Item, Kind};
use crate::error::{Context, Result, fail};
use crate::fetch;

pub struct Install<'a> {
    pub archive: &'a Path,
    /// False when a tracked build already put the files in place.
    pub extract: bool,
    pub held: bool,
    /// Take files over from the packages that own them.
    pub force: bool,
}

pub fn install(config: &Config, db: &Db, how: &Install) -> Result<()> {
    let info = archive::verify(config, how.archive)?;
    let old = db.files(&info.name)?;
    let old_hashes: HashMap<&str, &Option<String>> = old
        .iter()
        .filter_map(|item| {
            if let Kind::File(hash) = &item.kind {
                Some((item.path.as_str(), hash))
            } else {
                None
            }
        })
        .collect();
    let owners = db.owners()?;

    let mut entries = Vec::new();
    let mut unowned = Vec::new();
    archive::walk(
        how.archive,
        &mut |entry: &Entry, contents: &mut dyn Read| {
            entries.push(entry.clone());
            if how.extract && unowned_in_the_way(config, entry, contents, &owners)? {
                unowned.push(entry.path.clone());
            }
            Ok(())
        },
    )?;
    unowned.sort();
    let mut taken: HashMap<&str, Vec<String>> = HashMap::new();
    for entry in entries.iter().filter(|entry| entry.kind != EntryKind::Dir) {
        if let Some(owner) = owners.get(&entry.path).filter(|owner| **owner != info.name) {
            taken
                .entry(owner.as_str())
                .or_default()
                .push(entry.path.clone());
        }
    }
    if !unowned.is_empty() && !how.force {
        let mut lines: Vec<String> = unowned.iter().map(|path| format!("  {path}")).collect();
        let more = lines.len().saturating_sub(10);
        lines.truncate(10);
        let tail = if more > 0 {
            format!("\n  … and {more} more")
        } else {
            String::new()
        };
        return fail(format!(
            "{} {} would replace files no package owns (put there by hand or by another installer):\n{}{tail}\n--force replaces them.",
            info.name,
            info.version,
            lines.join("\n")
        ));
    }
    if !unowned.is_empty() {
        println!("   replaces {} file(s) no package owned", unowned.len());
    }
    if !taken.is_empty() && how.extract && !how.force {
        let mut lines: Vec<String> = taken
            .iter()
            .flat_map(|(owner, paths)| {
                paths
                    .iter()
                    .map(move |path| format!("  {path} (owned by {owner})"))
            })
            .collect();
        lines.sort();
        let more = lines.len().saturating_sub(10);
        lines.truncate(10);
        let tail = if more > 0 {
            format!("\n  … and {more} more")
        } else {
            String::new()
        };
        return fail(format!(
            "{} {} would overwrite files other packages own:\n{}{tail}\n--force takes them over.",
            info.name,
            info.version,
            lines.join("\n")
        ));
    }
    for (owner, paths) in &taken {
        println!("   takes {} path(s) over from {owner}", paths.len());
        disown(db, owner, paths)?;
    }

    let old_dirs: HashSet<&str> = old
        .iter()
        .filter(|item| item.kind == Kind::Dir)
        .map(|item| item.path.as_str())
        .collect();
    let mut items = Vec::new();
    if how.extract {
        let root = is_root();
        archive::walk(
            how.archive,
            &mut |entry: &Entry, contents: &mut dyn Read| {
                let target = config.path(&entry.path);
                match &entry.kind {
                    EntryKind::Dir => {
                        let existed = target.is_dir();
                        if !existed {
                            std::fs::create_dir_all(&target).ctx(&target)?;
                            set_owner(&target, entry, root)?;
                            std::fs::set_permissions(
                                &target,
                                std::fs::Permissions::from_mode(entry.mode),
                            )
                            .ctx(&target)?;
                        }
                        if !existed || old_dirs.contains(entry.path.as_str()) {
                            items.push(Item {
                                path: entry.path.clone(),
                                kind: Kind::Dir,
                            });
                        }
                    }
                    EntryKind::File => {
                        let protect = is_config(&entry.path)
                            && target.exists()
                            && match old_hashes.get(entry.path.as_str()) {
                                Some(Some(hash)) => {
                                    fetch::sha256(&target).ok().as_ref() != Some(hash)
                                }
                                Some(None) => true,
                                None => !owners.contains_key(&entry.path),
                            };
                        let destination = if protect {
                            target.with_file_name(format!("{}.autark-new", file_name(&target)))
                        } else {
                            target.clone()
                        };
                        let hash = write_file(&destination, entry, contents, root)?;
                        if protect {
                            println!(
                                "   kept your {}; the package's version is {}.autark-new",
                                entry.path, entry.path
                            );
                        }
                        items.push(Item {
                            path: entry.path.clone(),
                            kind: Kind::File(Some(hash)),
                        });
                    }
                    EntryKind::Link(link) => {
                        if target.is_dir() && !target.is_symlink() {
                            return fail(format!(
                                "{}: a folder is in the way of a symlink",
                                target.display()
                            ));
                        }
                        let temporary = temporary(&target);
                        let _ = std::fs::remove_file(&temporary);
                        std::os::unix::fs::symlink(link, &temporary).ctx(&temporary)?;
                        if root {
                            std::os::unix::fs::lchown(&temporary, Some(entry.uid), Some(entry.gid))
                                .ctx(&temporary)?;
                        }
                        std::fs::rename(&temporary, &target).ctx(&target)?;
                        items.push(Item {
                            path: entry.path.clone(),
                            kind: Kind::Link,
                        });
                    }
                }
                Ok(())
            },
        )?;
    } else {
        for entry in &entries {
            let kind = match entry.kind {
                EntryKind::Dir => Kind::Dir,
                EntryKind::Link(_) => Kind::Link,
                EntryKind::File => Kind::File(Some(fetch::sha256(&config.path(&entry.path))?)),
            };
            items.push(Item {
                path: entry.path.clone(),
                kind,
            });
        }
    }

    // What the old build had and this one doesn't.
    let now: HashSet<&str> = items.iter().map(|item| item.path.as_str()).collect();
    let leftovers: Vec<Item> = old
        .iter()
        .filter(|item| !now.contains(item.path.as_str()))
        .cloned()
        .collect();
    remove_items(config, db, &info.name, &leftovers)?;

    // The database is synced as it's saved; the new files must reach the disk before it, or a power cut can leave
    // an empty library under a package that reads as installed.
    // SAFETY: sync takes no arguments and cannot fail.
    unsafe { libc::sync() };
    let installed = Installed {
        name: info.name.clone(),
        version: info.version.clone(),
        depends: info.depends.clone(),
        mode: info.mode.clone(),
        installed: db::now(),
        archive: Some(info.file_name()),
        held: how.held,
    };
    db.save(&installed, &items)?;
    ldconfig(config, &items);
    println!(
        "   installed {} {} ({} paths)",
        info.name,
        info.version,
        items.len()
    );
    Ok(())
}

pub fn remove(config: &Config, db: &Db, name: &str) -> Result<()> {
    let items = db.files(name)?;
    remove_items(config, db, name, &items)?;
    db.delete(name)?;
    ldconfig(config, &items);
    println!("   removed {name}");
    Ok(())
}

/// Removes `items` that `name` still owns: files and symlinks, then the folders it created once they're empty.
fn remove_items(config: &Config, db: &Db, name: &str, items: &[Item]) -> Result<()> {
    let owners = db.owners()?;
    for item in items.iter().filter(|item| item.kind != Kind::Dir) {
        if owners.get(&item.path).is_some_and(|owner| owner != name) {
            continue;
        }
        let path = config.path(&item.path);
        if let Kind::File(hash) = &item.kind
            && is_config(&item.path)
            && path.exists()
            && (hash.is_none() || fetch::sha256(&path).ok() != *hash)
        {
            println!("   kept {} (changed since it was installed)", item.path);
            continue;
        }
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return fail(format!("{}: {error}", path.display())),
        }
    }
    let shared = db.dirs()?;
    let mut dirs: Vec<&Item> = items
        .iter()
        .filter(|item| {
            item.kind == Kind::Dir
                && !shared
                    .get(&item.path)
                    .is_some_and(|names| names.iter().any(|other| other != name))
        })
        .collect();
    dirs.sort_by_key(|item| std::cmp::Reverse(item.path.matches('/').count()));
    for item in dirs {
        // Fails while anything is left inside, which is what keeps folders others use.
        let _ = std::fs::remove_dir(config.path(&item.path));
    }
    Ok(())
}

/// Whether this archive entry would replace something no package owns that differs from what the archive has.
/// Folders are shared and never count; a file in /etc is kept anyway (the package's goes beside it).
fn unowned_in_the_way(
    config: &Config,
    entry: &Entry,
    contents: &mut dyn Read,
    owners: &HashMap<String, String>,
) -> Result<bool> {
    if entry.kind == EntryKind::Dir || owners.contains_key(&entry.path) || is_config(&entry.path) {
        return Ok(false);
    }
    let target = config.path(&entry.path);
    let Ok(meta) = std::fs::symlink_metadata(&target) else {
        return Ok(false);
    };
    let same = match &entry.kind {
        EntryKind::Link(link) => {
            meta.file_type().is_symlink()
                && std::fs::read_link(&target).is_ok_and(|now| now == *link)
        }
        EntryKind::File => {
            meta.is_file()
                && fetch::digest::<sha2::Sha256>(contents).ctx(entry.path.as_str())?
                    == fetch::digest::<sha2::Sha256>(
                        &mut std::fs::File::open(&target).ctx(&target)?,
                    )
                    .ctx(&target)?
        }
        EntryKind::Dir => true,
    };
    Ok(!same)
}

/// Drops `paths` from another package's file list, when a newer package takes them over.
fn disown(db: &Db, owner: &str, paths: &[String]) -> Result<()> {
    let Some(info) = db.get(owner)? else {
        return Ok(());
    };
    let gone: HashSet<&str> = paths.iter().map(String::as_str).collect();
    let items: Vec<Item> = db
        .files(owner)?
        .into_iter()
        .filter(|item| !gone.contains(item.path.as_str()))
        .collect();
    db.save(&info, &items)
}

fn write_file(target: &Path, entry: &Entry, contents: &mut dyn Read, root: bool) -> Result<String> {
    use sha2::Digest;
    use std::io::Write;
    if target.is_dir() && !target.is_symlink() {
        return fail(format!(
            "{}: a folder is in the way of a file",
            target.display()
        ));
    }
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).ctx(parent)?;
    }
    let temporary = temporary(target);
    let mut file = std::fs::File::create(&temporary).ctx(&temporary)?;
    let mut hasher = sha2::Sha256::new();
    let mut buffer = vec![0; 1 << 16];
    loop {
        let read = contents.read(&mut buffer).ctx(&temporary)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        file.write_all(&buffer[..read]).ctx(&temporary)?;
    }
    file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(entry.mtime))
        .ctx(&temporary)?;
    drop(file);
    // Owner first: chown clears setuid bits.
    set_owner(&temporary, entry, root)?;
    std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(entry.mode))
        .ctx(&temporary)?;
    std::fs::rename(&temporary, target).ctx(target)?;
    Ok(fetch::hex(&hasher.finalize()))
}

fn set_owner(path: &Path, entry: &Entry, root: bool) -> Result<()> {
    if root {
        std::os::unix::fs::lchown(path, Some(entry.uid), Some(entry.gid)).ctx(path)?;
    }
    Ok(())
}

fn temporary(target: &Path) -> std::path::PathBuf {
    target.with_file_name(format!(
        ".{}.autark-pkg-{}",
        file_name(target),
        std::process::id()
    ))
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn is_config(path: &str) -> bool {
    path.starts_with("/etc/")
}

/// Refreshes the linker cache when libraries came or went. Needs root (`-r` chroots).
fn ldconfig(config: &Config, items: &[Item]) {
    if !is_root()
        || !items
            .iter()
            .any(|item| item.path.contains("/lib") && item.path.contains(".so"))
    {
        return;
    }
    let mut command = Command::new("ldconfig");
    if !config.is_live() {
        command.arg("-r").arg(&config.root);
    }
    if !command.status().is_ok_and(|status| status.success()) {
        println!("   ldconfig failed; run it by hand");
    }
}

/// Build folders left by failed builds are kept this long for a look, then `clean` drops them.
pub const TREE_DAYS: u64 = 7;

/// What `clean` removed (or would remove, on a dry run).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Cleaned {
    pub archives: Vec<PathBuf>,
    pub trees: Vec<PathBuf>,
    pub bytes: u64,
}

/// Drops the archives beyond the newest `config.keep` of each package, and build folders older than [`TREE_DAYS`] days.
///
/// The package installed always keeps its archive, so a reinstall or a rollback has it. Only regular files named
/// `<name>-<version>-<release>.tar.zst` in the cache and real folders named `<name>-<version>-<release>` in the build
/// folder are touched: a link, a half-written `.part` or anything else is left alone.
pub fn clean(config: &Config, db: &Db, now: SystemTime, dry_run: bool) -> Result<Cleaned> {
    clean_with(config, db, now, dry_run, config.is_live())
}

/// The cached file of the installed version of `name`, which nothing may drop.
pub fn installed_archive(config: &Config, db: &Db, name: &str) -> Option<PathBuf> {
    let package = db.get(name).ok().flatten()?;
    Some(
        config
            .cache
            .join(archive::file_name(name, &package.version)),
    )
}

fn clean_with(
    config: &Config,
    db: &Db,
    now: SystemTime,
    dry_run: bool,
    live: bool,
) -> Result<Cleaned> {
    let mut cleaned = Cleaned::default();
    // A package folder with no info.toml is a damaged database, not an uninstalled package: its archives may be wanted.
    for entry in std::fs::read_dir(&config.db).into_iter().flatten() {
        let entry = entry.ctx(&config.db)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
        if is_folder && !name.starts_with('.') && !entry.path().join("info.toml").exists() {
            return fail(format!(
                "{name} has no info.toml in the package database {}: it looks damaged, so nothing was dropped",
                config.db.display()
            ));
        }
    }
    let installed = db.all()?;
    // On the running system an empty database beside archives means the database is gone or unread, not that nothing is
    // installed; dropping by "newest two" then could remove what every installed package would be reinstalled from.
    if live && installed.is_empty() && has_archives(&config.cache) {
        return fail(format!(
            "the package database {} is empty or missing but {} holds archives: refusing to drop anything",
            config.db.display(),
            config.cache.display()
        ));
    }

    let mut packages: BTreeMap<String, Vec<(SystemTime, String, PathBuf)>> = BTreeMap::new();
    for entry in std::fs::read_dir(&config.cache).into_iter().flatten() {
        let entry = entry.ctx(&config.cache)?;
        let file = entry.file_name().to_string_lossy().into_owned();
        let Some(stem) = file.strip_suffix(".tar.zst") else {
            continue;
        };
        let Some((name, _)) = split_versioned(stem) else {
            continue;
        };
        // A rebuild can replace or remove it between the listing and now.
        let meta = match std::fs::symlink_metadata(entry.path()) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error).ctx(&config.cache),
        };
        if !meta.is_file() {
            continue;
        }
        let modified = meta.modified().ctx(&config.cache)?;
        packages
            .entry(name.to_owned())
            .or_default()
            .push((modified, file, entry.path()));
    }
    for (name, mut builds) in packages {
        // Newest first; on the same time the higher version is newer (1.10 beats 1.9), so the same two are kept every time.
        builds.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| version_key(&b.1).cmp(&version_key(&a.1)))
        });
        let installed_file = installed
            .get(&name)
            .map(|package| archive::file_name(&name, &package.version));
        for (_, file, path) in builds.into_iter().skip(config.keep) {
            if installed_file.as_deref() == Some(file.as_str()) {
                continue;
            }
            let signature = archive::signature_path(&path);
            cleaned.bytes += size_of(&path) + size_of(&signature);
            if !dry_run {
                remove_if_there(&path)?;
                remove_if_there(&signature)?;
            }
            cleaned.archives.push(path);
        }
    }

    let limit = Duration::from_secs(TREE_DAYS * 86400);
    for entry in std::fs::read_dir(&config.builds).into_iter().flatten() {
        let entry = entry.ctx(&config.builds)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        // `file_type` does not follow a link, so a link someone left here is not a folder.
        let is_folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
        if !is_folder || split_versioned(&name).is_none() {
            continue;
        }
        let age = match entry.metadata().and_then(|meta| meta.modified()) {
            Ok(age) => age,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error).ctx(&config.builds),
        };
        if now.duration_since(age).is_ok_and(|age| age > limit) {
            let path = entry.path();
            cleaned.bytes += size_of(&path);
            if !dry_run {
                take_back(&config.builds, &name).ctx(&path)?;
                match std::fs::remove_dir_all(&path) {
                    Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                        return Err(error).ctx(&path);
                    }
                    _ => {}
                }
            }
            cleaned.trees.push(path);
        }
    }
    cleaned.archives.sort();
    cleaned.trees.sort();
    Ok(cleaned)
}

/// Makes the build folder `name` in `builds`, and every folder in it, root's (when run as root) and writable by its
/// owner, so it can be removed. A failed build leaves its folder the build user's, and root without CAP_DAC_OVERRIDE
/// (a hardened unit) may not delete in it. Every folder is opened from its parent's descriptor with O_NOFOLLOW, and
/// changed through that descriptor, so a link swapped in by the build user can never point the change elsewhere. Only
/// folders change: removing a file needs write permission on its folder alone.
fn take_back(builds: &Path, name: &str) -> std::io::Result<()> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;

    fn open_at(parent: libc::c_int, name: &std::ffi::CStr) -> std::io::Result<Option<OwnedFd>> {
        let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        // SAFETY: a valid descriptor and a NUL-terminated name; the result is checked.
        let fd = unsafe { libc::openat(parent, name.as_ptr(), flags) };
        if fd < 0 {
            let error = std::io::Error::last_os_error();
            // Not a folder (a file, or a link: O_NOFOLLOW refuses it), or gone: nothing to take back.
            return match error.raw_os_error() {
                Some(libc::ENOTDIR | libc::ELOOP | libc::ENOENT) => Ok(None),
                _ => Err(error),
            };
        }
        // SAFETY: fd was just opened and nothing else owns it.
        Ok(Some(unsafe { OwnedFd::from_raw_fd(fd) }))
    }

    fn walk(folder: &OwnedFd, root: bool) -> std::io::Result<()> {
        let fd = folder.as_raw_fd();
        // SAFETY: plain system calls on a descriptor this function holds.
        unsafe {
            if root && libc::fchown(fd, 0, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::fchmod(fd, 0o700) != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        // The names, read through the descriptor's own entry in /proc, which names this folder whatever happens to the path.
        let listing = std::fs::read_dir(format!("/proc/self/fd/{fd}"))?;
        for entry in listing {
            let entry = entry?;
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let name = CString::new(entry.file_name().as_bytes())
                .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidData))?;
            if let Some(child) = open_at(fd, &name)? {
                walk(&child, root)?;
            }
        }
        Ok(())
    }

    let parent = std::fs::File::open(builds)?;
    let name =
        CString::new(name).map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidData))?;
    // SAFETY: geteuid has no failure.
    let root = unsafe { libc::geteuid() } == 0;
    match open_at(parent.as_raw_fd(), &name)? {
        Some(folder) => walk(&folder, root),
        None => Ok(()),
    }
}

/// Whether the cache holds any archive.
fn has_archives(cache: &Path) -> bool {
    std::fs::read_dir(cache)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| entry.file_name().to_string_lossy().ends_with(".tar.zst"))
}

/// The numbers in an archive's version, to compare versions as numbers.
fn version_key(file: &str) -> Vec<u64> {
    let version = file
        .strip_suffix(".tar.zst")
        .and_then(split_versioned)
        .map_or("", |(_, version)| version);
    version
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .map(|part| part.parse().unwrap_or(0))
        .collect()
}

/// `(name, version-release)` from `name-version-release`, where the version starts with a digit. Package names hold dashes
/// (`foo-bar-1.0-1`), a version holds none.
fn split_versioned(stem: &str) -> Option<(&str, &str)> {
    let (left, release) = stem.rsplit_once('-')?;
    let (name, version) = left.rsplit_once('-')?;
    let ok = !name.is_empty()
        && version.starts_with(|c: char| c.is_ascii_digit())
        && !release.is_empty();
    ok.then(|| (name, &stem[name.len() + 1..]))
}

/// The bytes in a file, or in a folder and everything under it, without following links.
fn size_of(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if !meta.is_dir() {
        return meta.len();
    }
    std::fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| size_of(&entry.path()))
        .sum()
}

fn remove_if_there(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error).ctx(path),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod clean_tests {
    use super::*;
    use std::fs::File;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A repository of its own under the build folder (not /tmp), one per call.
    fn repo() -> (PathBuf, Config) {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!(
                "clean-test-{}-{}",
                std::process::id(),
                CALLS.fetch_add(1, Ordering::Relaxed)
            ));
        let _ = std::fs::remove_dir_all(&root);
        let config = Config::load(&root, None, Some(&root)).unwrap();
        std::fs::create_dir_all(&config.cache).unwrap();
        std::fs::create_dir_all(&config.builds).unwrap();
        (root, config)
    }

    /// An archive of 100 bytes and its 3-byte signature, `age` seconds old.
    fn archive(config: &Config, file: &str, age: u64) -> PathBuf {
        let path = config.cache.join(file);
        std::fs::write(&path, vec![0u8; 100]).unwrap();
        std::fs::write(archive::signature_path(&path), "sig").unwrap();
        let when = SystemTime::now() - Duration::from_secs(age);
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(when)
            .unwrap();
        path
    }

    fn tree(config: &Config, name: &str, days_old: u64) -> PathBuf {
        let path = config.builds.join(name);
        std::fs::create_dir_all(path.join("src")).unwrap();
        std::fs::write(path.join("src/big.o"), vec![0u8; 1000]).unwrap();
        let when = SystemTime::now() - Duration::from_secs(days_old * 86400);
        File::open(&path).unwrap().set_modified(when).unwrap();
        path
    }

    fn installed(db: &Db, name: &str, version: &str) {
        db.save(
            &Installed {
                name: name.into(),
                version: version.into(),
                depends: Vec::new(),
                mode: "staged".into(),
                installed: 0,
                archive: Some(archive::file_name(name, version)),
                held: false,
            },
            &[],
        )
        .unwrap();
    }

    #[test]
    fn clean_keeps_the_newest_two_of_each_package() {
        let (root, config) = repo();
        let old = archive(&config, "zlib-1.3.0-1.tar.zst", 3000);
        let mid = archive(&config, "zlib-1.3.1-1.tar.zst", 2000);
        let new = archive(&config, "zlib-1.3.2-1.tar.zst", 1000);
        let only = archive(&config, "bash-5.2-1.tar.zst", 3000);
        let db = Db::open(&config).unwrap();
        let cleaned = clean(&config, &db, SystemTime::now(), false).unwrap();
        assert!(!old.exists() && !archive::signature_path(&old).exists());
        assert!(mid.exists() && new.exists() && only.exists());
        assert!(archive::signature_path(&mid).exists());
        assert_eq!(cleaned.archives, [old]);
        assert_eq!(cleaned.bytes, 100 + 3, "the archive and its signature");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn clean_tells_packages_with_dashes_in_their_names_apart() {
        let (root, config) = repo();
        let foo: Vec<PathBuf> = (0..3)
            .map(|n| archive(&config, &format!("foo-1.{n}-1.tar.zst"), 3000 - n * 100))
            .collect();
        let foo_bar: Vec<PathBuf> = (0..2)
            .map(|n| archive(&config, &format!("foo-bar-2.{n}-1.tar.zst"), 3000 - n * 100))
            .collect();
        let db = Db::open(&config).unwrap();
        clean(&config, &db, SystemTime::now(), false).unwrap();
        assert!(!foo[0].exists() && foo[1].exists() && foo[2].exists());
        assert!(
            foo_bar.iter().all(|path| path.exists()),
            "foo-bar has only two"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn clean_never_drops_the_installed_build_even_when_it_is_old() {
        let (root, config) = repo();
        let installed_one = archive(&config, "zlib-1.3.0-1.tar.zst", 9000);
        let second_oldest = archive(&config, "zlib-1.3.1-1.tar.zst", 2000);
        archive(&config, "zlib-1.3.2-1.tar.zst", 1000);
        archive(&config, "zlib-1.3.3-1.tar.zst", 500);
        let db = Db::open(&config).unwrap();
        installed(&db, "zlib", "1.3.0-1");
        let cleaned = clean(&config, &db, SystemTime::now(), false).unwrap();
        assert!(installed_one.exists());
        assert_eq!(cleaned.archives, std::slice::from_ref(&second_oldest));
        assert!(!second_oldest.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn clean_on_a_dry_run_says_what_it_would_drop_and_drops_nothing() {
        let (root, config) = repo();
        let old = archive(&config, "zlib-1.3.0-1.tar.zst", 3000);
        archive(&config, "zlib-1.3.1-1.tar.zst", 2000);
        archive(&config, "zlib-1.3.2-1.tar.zst", 1000);
        let stale = tree(&config, "zlib-1.2.0-1", 30);
        let db = Db::open(&config).unwrap();
        let cleaned = clean(&config, &db, SystemTime::now(), true).unwrap();
        assert_eq!(cleaned.archives, std::slice::from_ref(&old));
        assert_eq!(cleaned.trees, std::slice::from_ref(&stale));
        assert!(old.exists() && stale.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn clean_drops_build_folders_older_than_a_week_and_keeps_newer_ones() {
        let (root, config) = repo();
        let stale = tree(&config, "zlib-1.2.0-1", 8);
        let recent = tree(&config, "zlib-1.3.0-1", 2);
        let db = Db::open(&config).unwrap();
        let cleaned = clean(&config, &db, SystemTime::now(), false).unwrap();
        assert!(!stale.exists() && recent.exists());
        assert_eq!(cleaned.trees, [stale]);
        assert!(cleaned.bytes >= 1000);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn clean_takes_back_a_build_folder_it_may_not_write_and_drops_it() {
        // A failed build leaves its folder owned by the build user; root without CAP_DAC_OVERRIDE may not write in it.
        // The same refusal for this test's user: folders without write permission for their owner.
        use std::os::unix::fs::PermissionsExt;
        let (root, config) = repo();
        let stale = tree(&config, "zlib-1.2.0-1", 8);
        std::fs::create_dir_all(stale.join("dest/usr")).unwrap();
        // A link to a folder outside, which must not be changed through it.
        let outside = root.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o555)).unwrap();
        std::os::unix::fs::symlink(&outside, stale.join("dest/link")).unwrap();
        for folder in ["dest/usr", "dest", "src"] {
            std::fs::set_permissions(stale.join(folder), std::fs::Permissions::from_mode(0o555))
                .unwrap();
        }
        let when = SystemTime::now() - Duration::from_secs(8 * 86400);
        File::open(&stale).unwrap().set_modified(when).unwrap();
        std::fs::set_permissions(&stale, std::fs::Permissions::from_mode(0o555)).unwrap();
        let db = Db::open(&config).unwrap();
        let cleaned = clean(&config, &db, SystemTime::now(), false).unwrap();
        assert!(!stale.exists());
        assert_eq!(cleaned.trees, [stale]);
        let mode = std::fs::metadata(&outside).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o555, "the folder behind the link was changed");
        std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn clean_leaves_alone_what_is_not_an_archive_or_a_build_folder() {
        let (root, config) = repo();
        let note = config.cache.join("README");
        std::fs::write(&note, "keep me").unwrap();
        let partial = config.cache.join("zlib-1.3.0-1.part");
        std::fs::write(&partial, "being written").unwrap();
        let odd = config.cache.join("zlib.tar.zst");
        std::fs::write(&odd, "x").unwrap();
        let file_among_trees = config.builds.join("notes.txt");
        std::fs::write(&file_among_trees, "x").unwrap();
        let link = config.builds.join("zlib-9.9-9");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        let db = Db::open(&config).unwrap();
        let far_future = SystemTime::now() + Duration::from_secs(40 * 86400);
        let cleaned = clean(&config, &db, far_future, false).unwrap();
        assert!(note.exists() && partial.exists() && odd.exists() && file_among_trees.exists());
        assert!(root.exists(), "a link to somewhere else is not followed");
        assert!(
            cleaned.archives.is_empty() && cleaned.trees.is_empty(),
            "{cleaned:?}"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn clean_with_no_cache_or_build_folder_is_fine() {
        let (root, config) = repo();
        std::fs::remove_dir_all(&config.cache).unwrap();
        std::fs::remove_dir_all(&config.builds).unwrap();
        let db = Db::open(&config).unwrap();
        assert_eq!(
            clean(&config, &db, SystemTime::now(), false).unwrap(),
            Cleaned::default()
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Same time on every archive: which two are newest has to come from the versions, and 1.10 is newer than 1.9.
    #[test]
    fn clean_with_equal_times_goes_by_version_not_by_spelling() {
        let (root, config) = repo();
        let when = SystemTime::now() - Duration::from_secs(5000);
        let made: Vec<PathBuf> = ["1.2-1", "1.9-1", "1.10-1"]
            .iter()
            .map(|version| {
                let path = archive(&config, &format!("zlib-{version}.tar.zst"), 0);
                File::options()
                    .write(true)
                    .open(&path)
                    .unwrap()
                    .set_modified(when)
                    .unwrap();
                path
            })
            .collect();
        let db = Db::open(&config).unwrap();
        clean(&config, &db, SystemTime::now(), false).unwrap();
        assert!(!made[0].exists(), "1.2 is the oldest");
        assert!(made[1].exists() && made[2].exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn clean_leaves_a_symlinked_archive_and_what_it_points_at_alone() {
        let (root, config) = repo();
        let target = root.join("elsewhere.tar.zst");
        std::fs::write(&target, "precious").unwrap();
        let link = config.cache.join("zlib-1.0-1.tar.zst");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        archive(&config, "zlib-1.1-1.tar.zst", 2000);
        archive(&config, "zlib-1.2-1.tar.zst", 1000);
        let db = Db::open(&config).unwrap();
        let cleaned = clean(&config, &db, SystemTime::now(), false).unwrap();
        assert!(std::fs::symlink_metadata(&link).is_ok() && target.exists());
        assert!(cleaned.archives.is_empty(), "{cleaned:?}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// On the live system an empty database beside a full cache means the database is gone or unread, not that nothing is
    /// installed: dropping then could remove the archive of every installed package.
    #[test]
    fn clean_on_a_live_root_refuses_when_the_database_is_empty_but_the_cache_is_not() {
        let (root, config) = repo();
        let old = archive(&config, "zlib-1.3.0-1.tar.zst", 3000);
        archive(&config, "zlib-1.3.1-1.tar.zst", 2000);
        archive(&config, "zlib-1.3.2-1.tar.zst", 1000);
        let db = Db::open(&config).unwrap();
        let error = clean_with(&config, &db, SystemTime::now(), false, true).unwrap_err();
        assert!(error.0.contains("database"), "{error}");
        assert!(old.exists(), "nothing was dropped");
        // Off the live system (a test root, a chroot being prepared) the same state is just an empty system.
        assert!(clean_with(&config, &db, SystemTime::now(), false, false).is_ok());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn clean_on_a_live_root_with_nothing_cached_is_fine_with_an_empty_database() {
        let (root, config) = repo();
        let db = Db::open(&config).unwrap();
        assert_eq!(
            clean_with(&config, &db, SystemTime::now(), false, true).unwrap(),
            Cleaned::default()
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn clean_on_a_live_root_refuses_when_the_database_folder_is_missing() {
        let (root, config) = repo();
        let old = archive(&config, "zlib-1.3.0-1.tar.zst", 3000);
        archive(&config, "zlib-1.3.1-1.tar.zst", 2000);
        archive(&config, "zlib-1.3.2-1.tar.zst", 1000);
        let db = Db::open(&config).unwrap();
        std::fs::remove_dir_all(&config.db).unwrap();
        assert!(clean_with(&config, &db, SystemTime::now(), false, true).is_err());
        assert!(old.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn clean_stops_at_a_package_folder_in_the_database_that_has_no_info() {
        let (root, config) = repo();
        let old = archive(&config, "zlib-1.3.0-1.tar.zst", 3000);
        archive(&config, "zlib-1.3.1-1.tar.zst", 2000);
        archive(&config, "zlib-1.3.2-1.tar.zst", 1000);
        let db = Db::open(&config).unwrap();
        installed(&db, "bash", "5.2-1");
        std::fs::create_dir_all(config.db.join("zlib")).unwrap();
        let error = clean(&config, &db, SystemTime::now(), false).unwrap_err();
        assert!(
            error.0.contains("zlib") && error.0.contains("info.toml"),
            "{error}"
        );
        assert!(old.exists(), "nothing was dropped");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_installed_archive_is_the_cached_file_of_the_installed_version() {
        let (root, config) = repo();
        let db = Db::open(&config).unwrap();
        assert_eq!(installed_archive(&config, &db, "zlib"), None);
        installed(&db, "zlib", "1.3.0-1");
        assert_eq!(
            installed_archive(&config, &db, "zlib"),
            Some(config.cache.join("zlib-1.3.0-1.tar.zst"))
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}

#[cfg(test)]
mod install_tests {
    use super::*;
    use crate::archive::PkgInfo;

    /// A system of its own under the build folder, with a signing key and a signed `hello 1.0-1` holding
    /// /usr/bin/hello and the link /usr/bin/hi → hello.
    fn system(test: &str) -> (PathBuf, Config, PathBuf) {
        let top = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("install-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        let config = Config::load(&top.join("root"), None, Some(&top)).unwrap();
        archive::keygen(&config).unwrap();
        let from = top.join("from");
        std::fs::create_dir_all(from.join("usr/bin")).unwrap();
        std::fs::write(from.join("usr/bin/hello"), "new\n").unwrap();
        std::os::unix::fs::symlink("hello", from.join("usr/bin/hi")).unwrap();
        std::fs::create_dir_all(&config.cache).unwrap();
        let info = PkgInfo {
            name: "hello".into(),
            version: "1.0-1".into(),
            depends: vec![],
            mode: "staged".into(),
            built: 100,
        };
        let out = config.cache.join(info.file_name());
        archive::pack(
            &config,
            &from,
            &[
                "/usr".into(),
                "/usr/bin".into(),
                "/usr/bin/hello".into(),
                "/usr/bin/hi".into(),
            ],
            &info,
            false,
            &out,
        )
        .unwrap();
        (top, config, out)
    }

    fn install(config: &Config, archive: &Path, force: bool) -> Result<()> {
        let db = Db::open(config)?;
        super::install(
            config,
            &db,
            &Install {
                archive,
                extract: true,
                held: false,
                force,
            },
        )
    }

    #[test]
    fn a_file_no_package_owns_is_not_replaced_without_force() {
        let (top, config, archive) = system("unowned");
        std::fs::create_dir_all(config.path("/usr/bin")).unwrap();
        std::fs::write(config.path("/usr/bin/hello"), "put here by hand\n").unwrap();
        let error = install(&config, &archive, false).unwrap_err().to_string();
        assert!(
            error.contains("no package owns") && error.contains("/usr/bin/hello"),
            "{error}"
        );
        assert_eq!(
            std::fs::read_to_string(config.path("/usr/bin/hello")).unwrap(),
            "put here by hand\n"
        );
        assert!(Db::open(&config).unwrap().get("hello").unwrap().is_none());
        install(&config, &archive, true).unwrap();
        assert_eq!(
            std::fs::read_to_string(config.path("/usr/bin/hello")).unwrap(),
            "new\n"
        );
        std::fs::remove_dir_all(&top).unwrap();
    }

    #[test]
    fn an_identical_unowned_file_or_link_is_no_reason_to_stop() {
        let (top, config, archive) = system("identical");
        std::fs::create_dir_all(config.path("/usr/bin")).unwrap();
        std::fs::write(config.path("/usr/bin/hello"), "new\n").unwrap();
        std::os::unix::fs::symlink("hello", config.path("/usr/bin/hi")).unwrap();
        install(&config, &archive, false).unwrap();
        // And installing again over its own files is fine too.
        install(&config, &archive, false).unwrap();
        std::fs::remove_dir_all(&top).unwrap();
    }

    #[test]
    fn an_unowned_link_pointing_elsewhere_counts() {
        let (top, config, archive) = system("link");
        std::fs::create_dir_all(config.path("/usr/bin")).unwrap();
        std::os::unix::fs::symlink("other", config.path("/usr/bin/hi")).unwrap();
        let error = install(&config, &archive, false).unwrap_err().to_string();
        assert!(error.contains("/usr/bin/hi"), "{error}");
        std::fs::remove_dir_all(&top).unwrap();
    }
}
