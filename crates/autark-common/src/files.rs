//! File code shared by Files, Notes and the widgets: atomic saves, free names, copying and
//! moving whole trees (with progress, cancel and no hang on a FIFO), and the freedesktop Trash
//! (so files trashed here show up in any other app's Trash, and the other way round).

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Writes through a temporary file beside `path`, so a reader never sees half a file, and a crash right after
/// leaves the old file or the new one, never an empty one.
///
/// The temporary has a name of its own (made with `O_EXCL`, so two writers, in one process or two, never share
/// one); it is synced, renamed over `path`, and then the folder is synced so the rename itself survives a
/// power cut. A failed write removes its temporary.
///
/// A link is followed, so the file it points at is replaced and the link stays a link (dotfiles kept in a repo stay
/// there). The new file keeps the old one's permissions, so a private (0600) file stays private.
pub fn write_atomically(path: &Path, contents: &[u8]) -> io::Result<()> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let path = &link_target(path);
    let mode = std::fs::metadata(path)
        .ok()
        .map(|metadata| metadata.permissions().mode() & 0o7777);
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (temporary, mut file) = loop {
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let temporary =
            path.with_file_name(format!(".{name}.{}.{unique}.saving", std::process::id()));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
        {
            Ok(file) => break (temporary, file),
            // Left by another process with the same id, long ago: take the next number.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };
    let saved = mode
        .map_or(Ok(()), |mode| {
            ignore_unsupported(file.set_permissions(std::fs::Permissions::from_mode(mode)))
        })
        .and_then(|()| file.write_all(contents))
        .and_then(|()| file.sync_all())
        .and_then(|()| std::fs::rename(&temporary, path));
    if let Err(error) = saved {
        let _ = std::fs::remove_file(&temporary);
        return Err(error);
    }
    // The rename is only durable once the folder is on disk too. A folder that can't be opened or synced
    // (some filesystems refuse) isn't a failed save: the file is in place.
    if let Some(folder) = path.parent().map(|parent| {
        if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        }
    }) {
        let _ = std::fs::File::open(folder).and_then(|folder| folder.sync_all());
    }
    Ok(())
}

/// Where `path` ends up once its links are followed; `path` itself when it isn't a link. A link to a file that isn't
/// there yet gives that file, so writing makes it. Links are followed up to 40 deep, as the kernel does.
fn link_target(path: &Path) -> PathBuf {
    let mut path = path.to_owned();
    for _ in 0..40 {
        let Ok(target) = std::fs::read_link(&path) else {
            break;
        };
        path = match path.parent() {
            Some(parent) if target.is_relative() => parent.join(target),
            _ => target,
        };
    }
    path
}

/// `name` in `dir` if it's free, otherwise "name 2", "name 3"… with any extension kept after
/// the number ("photo 2.jpg", "backup 2.tar.gz").
pub fn free_name(dir: &Path, name: &str) -> PathBuf {
    free_name_os(dir, OsStr::new(name))
}

/// [`free_name`] for a name that is bytes, not text: one that isn't UTF-8 is numbered without
/// being changed.
pub fn free_name_os(dir: &Path, name: &OsStr) -> PathBuf {
    (1..)
        .map(|n| {
            if n == 1 {
                dir.join(name)
            } else {
                dir.join(numbered(name, n))
            }
        })
        .find(|path| path.symlink_metadata().is_err())
        .expect("an endless range")
}

/// [`free_name_os`] for several files that are all to be made in `dir`: a free path for each of `names`, in order, and
/// none of them twice.
pub fn free_names(dir: &Path, names: &[OsString]) -> Vec<PathBuf> {
    let mut given: HashSet<PathBuf> = HashSet::new();
    // The number to try next for a name that came before, so that thousands of one name don't each count from 1.
    let mut next: HashMap<&OsStr, u32> = HashMap::new();
    names
        .iter()
        .map(|name| {
            let n = next.entry(name).or_insert(1);
            loop {
                let path = if *n == 1 {
                    dir.join(name)
                } else {
                    dir.join(numbered(name, *n))
                };
                *n += 1;
                if path.symlink_metadata().is_err() && given.insert(path.clone()) {
                    return path;
                }
            }
        })
        .collect()
}

/// "name 2.ext", as `free_name` numbers; a `.tar.gz` counts as one extension.
fn numbered(name: &OsStr, n: u32) -> OsString {
    let bytes = name.as_bytes();
    let split = extension_start(bytes);
    let mut out = bytes[..split].to_vec();
    out.extend_from_slice(format!(" {n}").as_bytes());
    out.extend_from_slice(&bytes[split..]);
    OsString::from_vec(out)
}

/// Where the extension starts in a name, or its length when it has none. A leading dot
/// (".bashrc") doesn't start one, and `.tar.xz` and the like start at the `.tar`.
fn extension_start(name: &[u8]) -> usize {
    let Some(dot) = name
        .iter()
        .rposition(|byte| *byte == b'.')
        .filter(|dot| *dot > 0)
    else {
        return name.len();
    };
    if dot > 4 && name[dot - 4..dot].eq_ignore_ascii_case(b".tar") {
        dot - 4
    } else {
        dot
    }
}

/// How far a copy or move has got.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Progress {
    pub bytes: u64,
    pub total_bytes: u64,
    pub items: usize,
    pub total_items: usize,
    /// The file being worked on.
    pub current: PathBuf,
}

/// What a copy or move carries along: the cancel flag, the progress callback, and what it found
/// on the way: special files it skipped and errors inside a tree, which don't stop the rest.
pub struct Tracker<'a> {
    cancel: Option<&'a AtomicBool>,
    report: Option<&'a mut dyn FnMut(&Progress)>,
    last_report: Option<Instant>,
    pub progress: Progress,
    /// Set once the cancel flag was seen; the work stopped there.
    pub cancelled: bool,
    /// FIFOs, sockets and devices: listed, not copied. Their type is read before anything is
    /// opened, and a file that turned into one since is opened without blocking and then skipped.
    pub skipped: Vec<PathBuf>,
    /// Things inside a tree that failed while the rest went on.
    pub errors: Vec<(PathBuf, io::Error)>,
    /// Set by a move across disks whose copy is complete but whose original couldn't be removed.
    pub leftover: bool,
}

impl<'a> Tracker<'a> {
    pub fn new(
        cancel: Option<&'a AtomicBool>,
        report: Option<&'a mut dyn FnMut(&Progress)>,
    ) -> Self {
        Self {
            cancel,
            report,
            last_report: None,
            progress: Progress::default(),
            cancelled: false,
            skipped: Vec::new(),
            errors: Vec::new(),
            leftover: false,
        }
    }

    /// No cancel flag, no callback.
    pub fn quiet() -> Tracker<'static> {
        Tracker::new(None, None)
    }

    pub fn set_totals(&mut self, bytes: u64, items: usize) {
        self.progress.total_bytes = bytes;
        self.progress.total_items = items;
    }

    /// Fails with `Interrupted` once the flag is set.
    pub fn check(&mut self) -> io::Result<()> {
        if self.cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            self.cancelled = true;
        }
        if self.cancelled {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        Ok(())
    }

    pub fn advance(&mut self, bytes: u64) {
        self.progress.bytes += bytes;
        self.emit(false);
    }

    pub fn item_done(&mut self, path: &Path) {
        self.progress.items += 1;
        path.clone_into(&mut self.progress.current);
        self.emit(false);
    }

    /// Reports the last state, whatever the pace.
    pub fn finish(&mut self) {
        self.emit(true);
    }

    fn emit(&mut self, force: bool) {
        let due = self
            .last_report
            .is_none_or(|last| last.elapsed() >= Duration::from_millis(100));
        if let Some(report) = self.report.as_mut()
            && (force || due)
        {
            report(&self.progress);
            self.last_report = Some(Instant::now());
        }
    }
}

/// How many bytes and items copying these would take. Links count as items, special files
/// not at all.
pub fn measure(paths: &[PathBuf]) -> (u64, usize) {
    fn walk(path: &Path, bytes: &mut u64, items: &mut usize) {
        let Ok(metadata) = path.symlink_metadata() else {
            return;
        };
        let kind = metadata.file_type();
        if kind.is_dir() {
            *items += 1;
            for child in std::fs::read_dir(path).into_iter().flatten().flatten() {
                walk(&child.path(), bytes, items);
            }
        } else if kind.is_symlink() {
            *items += 1;
        } else if !is_special(&kind) {
            *items += 1;
            *bytes += metadata.len();
        }
    }
    let (mut bytes, mut items) = (0, 0);
    for path in paths {
        walk(path, &mut bytes, &mut items);
    }
    (bytes, items)
}

/// A FIFO, socket or device: something to leave alone.
fn is_special(kind: &std::fs::FileType) -> bool {
    use std::os::unix::fs::FileTypeExt;
    kind.is_fifo() || kind.is_socket() || kind.is_block_device() || kind.is_char_device()
}

/// On a filesystem without Unix permissions (vfat, exFAT) setting them fails with EPERM or
/// ENOTSUP; the copy is no worse for it.
fn ignore_unsupported(result: io::Result<()>) -> io::Result<()> {
    // Linux's EPERM and ENOTSUP.
    match result {
        Err(error) if matches!(error.raw_os_error(), Some(1 | 95)) => Ok(()),
        result => result,
    }
}

/// Copies a file, a symlink (as a link) or a whole folder to `to`, which must not exist, keeping
/// permissions and times. Special files in a tree are skipped and listed in `tracker.skipped`;
/// an error on something inside a tree is listed in `tracker.errors` and the rest goes on. If
/// the copy is cancelled or the item itself can't be made, what was made is removed again.
///
/// The copy is made under a hidden name beside `to` (`.name.autark-part`), written to the disk (each file and
/// folder synced), and only then renamed to `to`, whose folder is synced too. So `to` never names half a copy:
/// a copy cut short by a crash, a pulled drive or a closed app leaves at most the hidden part, and a copy that
/// returns `Ok` is on the disk, not only in memory, which is what lets a move remove the original after it.
pub fn copy_item(from: &Path, to: &Path, tracker: &mut Tracker) -> io::Result<()> {
    if to.symlink_metadata().is_ok() {
        return Err(io::Error::from(io::ErrorKind::AlreadyExists));
    }
    let folder = to.parent().unwrap_or(Path::new("."));
    let name = to.file_name().unwrap_or_default();
    // Hidden, and named after what it will be: `.photo.jpg.autark-part`.
    let mut part_name = OsString::from(if name.as_bytes().starts_with(b".") {
        ""
    } else {
        "."
    });
    part_name.push(name);
    part_name.push(".autark-part");
    let part = free_name_os(folder, &part_name);
    let mut made = false;
    let mut result = copy_node(from, &part, tracker, &mut made);
    if result.is_ok() && made {
        result = rename_noreplace(&part, to);
        if result.is_ok() {
            sync_folder(folder);
        }
    }
    // Only what this call made is its to remove.
    if result.is_err() && made {
        let _ = remove_tree(&part);
    }
    result
}

/// Syncs a folder, so the names made in it are on the disk. A folder that can't be opened or synced (some
/// filesystems refuse) is left as it is: the files in it are synced already.
fn sync_folder(folder: &Path) {
    let _ = std::fs::File::open(folder).and_then(|folder| folder.sync_all());
}

/// `made` is set as soon as `to` exists because of this call.
fn copy_node(from: &Path, to: &Path, tracker: &mut Tracker, made: &mut bool) -> io::Result<()> {
    tracker.check()?;
    let metadata = from.symlink_metadata()?;
    let kind = metadata.file_type();
    if kind.is_symlink() {
        std::os::unix::fs::symlink(std::fs::read_link(from)?, to)?;
        *made = true;
        tracker.item_done(from);
    } else if kind.is_dir() {
        std::fs::create_dir(to)?;
        *made = true;
        for child in std::fs::read_dir(from)? {
            let child = match child {
                Ok(child) => child,
                Err(error) => {
                    tracker.errors.push((from.to_owned(), error));
                    continue;
                }
            };
            let (source, target) = (child.path(), to.join(child.file_name()));
            if let Err(error) = copy_node(&source, &target, tracker, &mut false) {
                if tracker.cancelled {
                    return Err(error);
                }
                tracker.errors.push((source, error));
            }
        }
        ignore_unsupported(std::fs::set_permissions(
            to,
            std::fs::Permissions::from_mode(metadata.mode() & 0o7777),
        ))?;
        if let Ok(folder) = std::fs::File::open(to) {
            if let Ok(origin) = std::fs::File::open(from) {
                copy_attributes(&origin, &folder);
            }
            copy_time(&metadata, &folder);
            let _ = folder.sync_all();
        }
        tracker.item_done(from);
    } else if is_special(&kind) {
        tracker.skipped.push(from.to_owned());
    } else {
        copy_file(from, to, &metadata, tracker, made)?;
    }
    Ok(())
}

/// The time is set on the open file, not on a name that might have been swapped meanwhile.
fn copy_time(metadata: &std::fs::Metadata, file: &std::fs::File) {
    if let Ok(modified) = metadata.modified() {
        let _ = file.set_modified(modified);
    }
}

fn copy_file(
    from: &Path,
    to: &Path,
    seen: &std::fs::Metadata,
    tracker: &mut Tracker,
    made: &mut bool,
) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;

    // Linux's O_NONBLOCK and O_NOFOLLOW (the second differs between architectures). A file that
    // turned into a FIFO or a link since `seen` was taken can't hang this or lead it elsewhere.
    const O_NONBLOCK: i32 = 0o4000;
    #[cfg(any(target_arch = "arm", target_arch = "aarch64"))]
    const O_NOFOLLOW: i32 = 0o100000;
    #[cfg(not(any(target_arch = "arm", target_arch = "aarch64")))]
    const O_NOFOLLOW: i32 = 0o400000;

    let source = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK | O_NOFOLLOW)
        .open(from)?;
    let metadata = source.metadata()?;
    if (metadata.dev(), metadata.ino()) != (seen.dev(), seen.ino()) {
        return Err(io::Error::other("it changed while being copied"));
    }
    if !metadata.is_file() {
        tracker.skipped.push(from.to_owned());
        return Ok(());
    }
    let target = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(to)?;
    *made = true;
    let result = (|| {
        copy_data(&source, &target, metadata.len(), true, tracker)?;
        // Before the permissions: a file that isn't ours to write may lose the right to set these.
        copy_attributes(&source, &target);
        ignore_unsupported(
            target.set_permissions(std::fs::Permissions::from_mode(metadata.mode() & 0o7777)),
        )?;
        copy_time(&metadata, &target);
        // On the disk, not only in memory: a move removes the original once the copy says it is done.
        target.sync_all()
    })();
    match result {
        Ok(()) => {
            tracker.item_done(from);
            Ok(())
        }
        Err(error) => {
            drop(target);
            let _ = std::fs::remove_file(to);
            Err(error)
        }
    }
}

/// The biggest piece copied between two checks for a cancel (and two progress reports).
const CHUNK: usize = 256 * 1024;

/// Writes the contents of `source`, `length` bytes long, into the empty `target`. Only the parts that hold data are
/// copied, so a sparse file (a disk image, a database with room kept) stays as small as it was and is copied at the
/// speed of what it holds; the holes are left in the copy, which is made the same length, and count as done in the
/// progress at once (the totals are the sizes the files say). The kernel moves the bytes itself (`copy_file_range`,
/// a reflink on a disk that has them); where it can't (another kind of disk, a file it won't take, or `kernel`
/// unset), a plain read and write does it, from the same place.
///
/// A file that says it is empty and isn't (`/proc` and `/sys` files) is read to its end. One that got shorter while
/// it was copied makes a copy of the length it has now, not one padded with zeros.
fn copy_data(
    source: &std::fs::File,
    target: &std::fs::File,
    length: u64,
    mut kernel: bool,
    tracker: &mut Tracker,
) -> io::Result<()> {
    use rustix::fs::{SeekFrom, seek};

    if length == 0 {
        let mut at = 0;
        loop {
            tracker.check()?;
            let copied = copy_by_hand(source, target, at, CHUNK)?;
            if copied == 0 {
                return Ok(());
            }
            at += copied as u64;
            tracker.advance(copied as u64);
        }
    }
    let mut at = 0;
    'pieces: while at < length {
        tracker.check()?;
        // The next piece with data in it, and where its hole starts. A disk that can't tell (EINVAL) is treated as
        // one piece with everything in it; no more data (ENXIO) means the rest is one hole.
        let (start, end) = match seek(source, SeekFrom::Data(at)) {
            Ok(start) => match seek(source, SeekFrom::Hole(start)) {
                Ok(end) => (start.min(length), end.min(length)),
                Err(_) => (start.min(length), length),
            },
            Err(rustix::io::Errno::NXIO) => break,
            Err(_) => (at, length),
        };
        if start > at {
            tracker.advance(start - at);
        }
        let mut done = start;
        while done < end {
            tracker.check()?;
            let want = (end - done).min(CHUNK as u64) as usize;
            let copied = if kernel {
                match copy_range(source, target, done, want) {
                    Ok(copied) => Some(copied),
                    // Not something the kernel will do here: do it by hand, from here on.
                    Err(_) => {
                        kernel = false;
                        None
                    }
                }
            } else {
                None
            };
            let copied = match copied {
                Some(copied) => copied,
                None => copy_by_hand(source, target, done, want)?,
            };
            if copied == 0 {
                // The source got shorter while it was copied.
                break 'pieces;
            }
            done += copied as u64;
            tracker.advance(copied as u64);
        }
        at = end;
    }
    // What is left after the last piece is a hole, as long as the file still reaches that far.
    let now = source
        .metadata()
        .map_or(length, |metadata| metadata.len().min(length));
    if length > at {
        tracker.advance(length - at);
    }
    target.set_len(now)
}

/// One `copy_file_range` of up to `want` bytes at `at` in both files; how many it moved.
fn copy_range(
    source: &std::fs::File,
    target: &std::fs::File,
    at: u64,
    want: usize,
) -> io::Result<usize> {
    let (mut from, mut to) = (at, at);
    loop {
        match rustix::fs::copy_file_range(source, Some(&mut from), target, Some(&mut to), want) {
            Err(rustix::io::Errno::INTR) => (from, to) = (at, at),
            result => return result.map_err(io::Error::from),
        }
    }
}

/// The same with a read and a write.
fn copy_by_hand(
    source: &std::fs::File,
    target: &std::fs::File,
    at: u64,
    want: usize,
) -> io::Result<usize> {
    use std::os::unix::fs::FileExt;

    let mut buffer = vec![0; want.min(256 * 1024)];
    loop {
        match source.read_at(&mut buffer, at) {
            Ok(0) => return Ok(0),
            Ok(read) => {
                target.write_all_at(&buffer[..read], at)?;
                return Ok(read);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

/// Gives `to` the extended attributes of `from` (where a download came from, tags, ACLs, capabilities…). One that
/// the disk or the user can't set (a disk with no attributes, `security.*` and `trusted.*` for another user) is
/// left out: the copy is still a copy.
fn copy_attributes(from: &impl std::os::fd::AsFd, to: &impl std::os::fd::AsFd) {
    let Ok(size) = rustix::fs::flistxattr_query(from) else {
        return;
    };
    if size == 0 {
        return;
    }
    let mut names = vec![0u8; size + 4096];
    let Ok(size) = rustix::fs::flistxattr(from, &mut names[..]) else {
        return;
    };
    for name in names[..size]
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
    {
        let Ok(name) = std::ffi::CString::new(name) else {
            continue;
        };
        let mut value = vec![0u8; rustix::fs::fgetxattr_query(from, &name).unwrap_or(0) + 256];
        let Ok(length) = rustix::fs::fgetxattr(from, &name, &mut value[..]) else {
            continue;
        };
        let _ = rustix::fs::fsetxattr(to, &name, &value[..length], rustix::fs::XattrFlags::empty());
    }
}

/// Moves to `to`, which must not exist: renames, or on another disk copies and then removes the
/// original, but only once the whole copy has succeeded. A copy that lost something (an error, a
/// special file, a cancel) is removed again and the original is left as it was.
pub fn move_item(from: &Path, to: &Path, tracker: &mut Tracker) -> io::Result<()> {
    match rename_noreplace(from, to) {
        Ok(()) => {
            tracker.item_done(from);
            return Ok(());
        }
        Err(error) if error.kind() == io::ErrorKind::CrossesDevices => {}
        Err(error) => return Err(error),
    }
    let (skipped, errors) = (tracker.skipped.len(), tracker.errors.len());
    copy_item(from, to, tracker)?;
    if tracker.skipped.len() > skipped || tracker.errors.len() > errors {
        let _ = remove_tree(to);
        return Err(io::Error::other(if tracker.skipped.len() > skipped {
            "it holds files that can't be moved to another disk"
        } else {
            "not everything could be copied, so the original stays"
        }));
    }
    remove_tree(from).map_err(|error| {
        tracker.leftover = true;
        io::Error::new(
            error.kind(),
            format!(
                "the copy at {} is complete, but the original couldn't be removed: {error}",
                to.display()
            ),
        )
    })
}

/// Renames without replacing: the name must be free, also if it was taken a moment ago. A file
/// goes by hard link and then unlink, which fails if `to` exists; a folder, and a disk without
/// hard links, by plain rename after a look (a name taken in that instant is replaced, but a
/// folder only if it is empty).
fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    if !from.symlink_metadata()?.is_dir() {
        match std::fs::hard_link(from, to) {
            Ok(()) => {
                return std::fs::remove_file(from).inspect_err(|_| {
                    let _ = std::fs::remove_file(to);
                });
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::AlreadyExists | io::ErrorKind::CrossesDevices
                ) =>
            {
                return Err(error);
            }
            Err(_) => {}
        }
    }
    if to.symlink_metadata().is_ok() {
        return Err(io::Error::from(io::ErrorKind::AlreadyExists));
    }
    std::fs::rename(from, to)
}

/// Copies a file, a symlink (as a link) or a whole folder, keeping permissions and times. Fails
/// if anything in it couldn't be copied (see [`copy_item`] to carry on past that).
pub fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    let mut tracker = Tracker::quiet();
    copy_item(from, to, &mut tracker)?;
    strict(tracker)
}

/// Renames, or copies and then removes when `to` is on another disk.
pub fn move_tree(from: &Path, to: &Path) -> io::Result<()> {
    let mut tracker = Tracker::quiet();
    move_item(from, to, &mut tracker)?;
    strict(tracker)
}

fn strict(tracker: Tracker) -> io::Result<()> {
    match (tracker.errors.into_iter().next(), tracker.skipped.first()) {
        (Some((_, error)), _) => Err(error),
        (None, Some(path)) => Err(io::Error::other(format!(
            "{} is not a regular file",
            path.display()
        ))),
        (None, None) => Ok(()),
    }
}

/// Renames `from` to `to`, which mustn't exist. Except that a different spelling of the same
/// name (`readme` to `README`) is allowed: on a disk that ignores case the new name *is* the
/// old one, and renaming straight over it would be refused.
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    if from == to {
        return Ok(());
    }
    if let Ok(existing) = to.symlink_metadata() {
        let own = from.symlink_metadata()?;
        let spellings = from.parent() == to.parent()
            && from
                .file_name()
                .map(|name| name.to_string_lossy().to_lowercase())
                == to
                    .file_name()
                    .map(|name| name.to_string_lossy().to_lowercase());
        if !spellings || (own.dev(), own.ino()) != (existing.dev(), existing.ino()) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "that name is already taken",
            ));
        }
        let parent = from.parent().unwrap_or(Path::new("."));
        let temporary = free_name_os(parent, OsStr::new(".autark-renaming"));
        std::fs::rename(from, &temporary)?;
        std::fs::rename(&temporary, to).inspect_err(|_| {
            let _ = std::fs::rename(&temporary, from);
        })?;
        // Where `to` is a second name for the file (a hard link), rename does nothing, and the
        // temporary name is still there.
        if temporary.symlink_metadata().is_ok() {
            std::fs::remove_file(&temporary)?;
        }
        return Ok(());
    }
    std::fs::rename(from, to)
}

/// Removes a file, a link or a whole folder. A folder you own but can't write to (a Go module cache, a read-only
/// copy) can't be emptied as it is, so on "permission denied" its folders are made writable for you and it is tried
/// once more. Nothing outside `path` is touched, and links are never followed.
pub fn remove_tree(path: &Path) -> io::Result<()> {
    let remove = || {
        if path.symlink_metadata()?.is_dir() {
            std::fs::remove_dir_all(path)
        } else {
            std::fs::remove_file(path)
        }
    };
    match remove() {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            writable(path, true);
            remove()
        }
        result => result,
    }
}

/// Gives the owner write and search on the folder `path`, and with `below` on every folder in it, so their entries
/// can be removed. Files keep their modes: removing a file needs only its folder to be writable.
fn writable(path: &Path, below: bool) {
    let Ok(metadata) = path.symlink_metadata() else {
        return;
    };
    if !metadata.is_dir() {
        return;
    }
    let mode = metadata.mode() & 0o7777;
    if mode & 0o700 != 0o700 {
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode | 0o700));
    }
    if below {
        for child in std::fs::read_dir(path).into_iter().flatten().flatten() {
            writable(&child.path(), true);
        }
    }
}

/// Whether `inner` is `outer` or somewhere inside it: a folder can't go into itself. Links are followed, so a
/// folder reached through a link (`~/link` to `~/A`, and copying `~/A` into `~/link`) is caught too; `outer` itself
/// is taken as it is, so a link copied into the folder it points to is only a link, and fine.
pub fn is_within(inner: &Path, outer: &Path) -> bool {
    if inner.starts_with(outer) {
        return true;
    }
    let outer = match (outer.parent(), outer.file_name()) {
        (Some(parent), Some(name)) => match parent.canonicalize() {
            Ok(parent) => parent.join(name),
            Err(_) => return false,
        },
        _ => outer.to_path_buf(),
    };
    inner
        .canonicalize()
        .is_ok_and(|inner| inner.starts_with(&outer))
}

/// Whether `path` is on the same disk as `folder` (or as the nearest folder above it that
/// exists), so that moving it there is a rename and not a copy. False when that can't be told.
pub fn same_disk(path: &Path, folder: &Path) -> bool {
    let device = |metadata: std::fs::Metadata| metadata.dev();
    match (
        path.symlink_metadata().map(device),
        folder
            .ancestors()
            .find_map(|dir| dir.metadata().ok())
            .map(device),
    ) {
        (Ok(path), Some(folder)) => path == folder,
        _ => false,
    }
}

/// One trashed item.
#[derive(Clone, Debug, PartialEq)]
pub struct Trashed {
    /// Where it is now, in the Trash's `files` folder.
    pub path: PathBuf,
    /// Where it came from.
    pub original: PathBuf,
    /// As the `.trashinfo` file says: local time, `2026-10-17T18:30:00`.
    pub deleted: String,
    info: PathBuf,
}

/// Why something couldn't be trashed.
#[derive(Debug)]
pub enum TrashError {
    /// The disk has no Trash a program may make (a read-only stick, a folder of someone else's):
    /// the file can only be deleted for good. Holds the top of that disk.
    NoTrashHere(PathBuf),
    Io(io::Error),
}

impl std::fmt::Display for TrashError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoTrashHere(top) => write!(f, "there is no Trash on {}", top.display()),
            Self::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for TrashError {}

impl From<io::Error> for TrashError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<TrashError> for io::Error {
    fn from(error: TrashError) -> Self {
        match error {
            TrashError::Io(error) => error,
            no_trash => Self::new(io::ErrorKind::Unsupported, no_trash.to_string()),
        }
    }
}

/// The home Trash, `$XDG_DATA_HOME/Trash`.
pub fn home_trash() -> PathBuf {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/share"))
        .join("Trash")
}

fn uid() -> u32 {
    std::fs::metadata("/proc/self")
        .map(|metadata| metadata.uid())
        .unwrap_or(0)
}

/// The Trash for `path`: `home_trash` on the home disk, otherwise `.Trash-<uid>` at the top of
/// the disk it's on, as the spec says. Also returns that disk's top, for errors.
fn trash_for(path: &Path, home_trash: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let device = path.symlink_metadata()?.dev();
    let home_device = home_trash
        .ancestors()
        .find_map(|dir| dir.metadata().ok())
        .map(|metadata| metadata.dev());
    let mut top = path.parent().unwrap_or(path).to_path_buf();
    while let Some(parent) = top.parent() {
        if parent.metadata().map(|metadata| metadata.dev()).ok() != Some(device) {
            break;
        }
        top = parent.to_path_buf();
    }
    if home_device == Some(device) {
        return Ok((home_trash.to_path_buf(), top));
    }
    Ok((top.join(format!(".Trash-{}", uid())), top))
}

/// Moves `path` to its Trash. `now` is the local time for the `.trashinfo` file.
pub fn trash(path: &Path, now: &str) -> io::Result<PathBuf> {
    Ok(trash_item(path, now, &home_trash())?.path)
}

/// [`trash`] with the home Trash given, which says where it went and why it couldn't.
pub fn trash_item(path: &Path, now: &str, home_trash: &Path) -> Result<Trashed, TrashError> {
    trash_item_as(path, path, now, home_trash)
}

/// Trashes `path` as if it were `original`: the Trash remembers that name and place for it, so Put Back
/// brings it there. For a file moved aside (under another name) and then to be trashed.
pub fn trash_item_as(
    path: &Path,
    original: &Path,
    now: &str,
    home_trash: &Path,
) -> Result<Trashed, TrashError> {
    let path = std::path::absolute(path)?;
    let original = std::path::absolute(original)?;
    let (trash, top) = trash_for(&path, home_trash)?;
    let (files, info) = (trash.join("files"), trash.join("info"));
    for folder in [&files, &info] {
        std::fs::create_dir_all(folder).map_err(|error| match error.kind() {
            io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
                TrashError::NoTrashHere(top.clone())
            }
            _ => match error.raw_os_error() {
                // EPERM
                Some(1) => TrashError::NoTrashHere(top.clone()),
                _ => TrashError::Io(error),
            },
        })?;
    }
    let name = original
        .file_name()
        .ok_or_else(|| io::Error::other("nothing to trash"))?;
    // The info file is made first and exclusively: that's how the spec claims a name.
    let mut n = 1;
    let (target, info_file) = loop {
        let candidate = if n == 1 {
            name.to_owned()
        } else {
            numbered(name, n)
        };
        // A leftover in `files` with no `.trashinfo` (a crash, another program) would make this
        // name fail for good: the number moves on instead.
        if files.join(&candidate).symlink_metadata().is_ok() {
            n += 1;
            continue;
        }
        let mut info_name = candidate.clone();
        info_name.push(".trashinfo");
        let info_file = info.join(info_name);
        match std::fs::File::options()
            .write(true)
            .create_new(true)
            .open(&info_file)
        {
            Ok(mut file) => {
                use std::io::Write;
                // In a drive's own Trash the path is from the top of the drive, as the Trash spec asks, so
                // Put Back still works where the drive is mounted under another name.
                let recorded = if trash == home_trash {
                    original.as_path()
                } else {
                    original.strip_prefix(&top).unwrap_or(&original)
                };
                write!(
                    file,
                    "[Trash Info]\nPath={}\nDeletionDate={now}\n",
                    escape(recorded)
                )?;
                break (files.join(&candidate), info_file);
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => n += 1,
            Err(err) => return Err(err.into()),
        }
    };
    if let Err(err) = move_tree(&path, &target) {
        let _ = std::fs::remove_file(&info_file);
        return Err(err.into());
    }
    Ok(Trashed {
        path: target,
        original,
        deleted: now.to_owned(),
        info: info_file,
    })
}

/// Everything in the home Trash and the Trash folders of mounted disks, newest first.
pub fn trashed(mounts: &[PathBuf]) -> Vec<Trashed> {
    // Every disk with a Trash of yours, not only the drives the caller lists: a file trashed in /tmp (its own disk)
    // goes to /tmp/.Trash-<uid>, and would otherwise never show.
    let mut all = mounts.to_vec();
    let own = format!(".Trash-{}", uid());
    for mount in mount_points() {
        if !all.contains(&mount) && mount.join(&own).is_dir() {
            all.push(mount);
        }
    }
    trashed_in(&home_trash(), &all)
}

/// Where every filesystem is mounted, from `/proc/self/mounts` (whose spaces and the like are written `\040`).
fn mount_points() -> Vec<PathBuf> {
    let Ok(table) = std::fs::read("/proc/self/mounts") else {
        return Vec::new();
    };
    table
        .split(|byte| *byte == b'\n')
        .filter_map(|line| line.split(|byte| *byte == b' ').nth(1))
        .map(|field| PathBuf::from(OsString::from_vec(unoctal(field))))
        .collect()
}

/// `\040` and the other three-digit octal escapes of the mount table, as bytes.
fn unoctal(field: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(field.len());
    let mut i = 0;
    while i < field.len() {
        if field[i] == b'\\'
            && let Some(digits) = field.get(i + 1..i + 4)
            && digits.iter().all(|digit| (b'0'..=b'7').contains(digit))
        {
            out.push(
                digits
                    .iter()
                    .fold(0u8, |n, digit| n.wrapping_mul(8) + (digit - b'0')),
            );
            i += 4;
        } else {
            out.push(field[i]);
            i += 1;
        }
    }
    out
}

/// [`trashed`] with the home Trash given.
pub fn trashed_in(home_trash: &Path, mounts: &[PathBuf]) -> Vec<Trashed> {
    let uid = uid();
    let mut trashes = vec![home_trash.to_path_buf()];
    trashes.extend(
        mounts
            .iter()
            .map(|mount| mount.join(format!(".Trash-{uid}"))),
    );
    let mut found = Vec::new();
    for trash in trashes {
        let Ok(entries) = std::fs::read_dir(trash.join("info")) else {
            continue;
        };
        for entry in entries.flatten() {
            let info = entry.path();
            let Some(name) = info
                .file_name()
                .and_then(|name| name.as_bytes().strip_suffix(b".trashinfo"))
                .map(|name| OsStr::from_bytes(name).to_owned())
            else {
                continue;
            };
            let Ok(text) = std::fs::read(&info) else {
                continue;
            };
            let (mut original, mut deleted) = (None, String::new());
            for line in text.split(|byte| *byte == b'\n') {
                if let Some(value) = line.strip_prefix(b"Path=") {
                    let value = PathBuf::from(OsString::from_vec(unescape(value)));
                    // Relative paths are relative to the disk the Trash is on.
                    original = Some(if value.is_absolute() {
                        value
                    } else {
                        trash.parent().unwrap_or(&trash).join(value)
                    });
                } else if let Some(value) = line.strip_prefix(b"DeletionDate=") {
                    deleted = String::from_utf8_lossy(value).trim_end().to_owned();
                }
            }
            let path = trash.join("files").join(name);
            if let Some(original) = original
                && path.symlink_metadata().is_ok()
            {
                found.push(Trashed {
                    path,
                    original,
                    deleted,
                    info,
                });
            }
        }
    }
    found.sort_by(|a, b| b.deleted.cmp(&a.deleted));
    found
}

/// Puts an item back where it was; under a free name if that's taken now. Returns where it went.
pub fn restore(item: &Trashed) -> io::Result<PathBuf> {
    let parent = item
        .original
        .parent()
        .ok_or_else(|| io::Error::other("no folder to restore into"))?;
    std::fs::create_dir_all(parent)?;
    let name = item.original.file_name().unwrap_or_default();
    let target = free_name_os(parent, name);
    move_tree(&item.path, &target)?;
    let _ = std::fs::remove_file(&item.info);
    Ok(target)
}

/// Deletes an item for good.
pub fn delete(item: &Trashed) -> io::Result<()> {
    remove_tree(&item.path)?;
    let _ = std::fs::remove_file(&item.info);
    Ok(())
}

/// The spec's `Path=` value: the path with anything outside the safe set percent-encoded.
fn escape(path: &Path) -> String {
    let mut out = String::new();
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-_.~!$&'()*+,;=:@".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn unescape(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if text[i] == b'%'
            && let Some(byte) = text
                .get(i + 1..i + 3)
                .and_then(|hex| std::str::from_utf8(hex).ok())
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(text[i]);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("autark-files-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn attribute(path: &Path, name: &str) -> Option<Vec<u8>> {
        let file = std::fs::File::open(path).ok()?;
        let mut value = [0u8; 256];
        let length = rustix::fs::fgetxattr(&file, name, &mut value[..]).ok()?;
        Some(value[..length].to_vec())
    }

    /// Sets an attribute, or says the disk the tests run on can't hold one (the test is then no test).
    fn set_attribute(path: &Path, name: &str, value: &[u8]) -> bool {
        let file = std::fs::File::open(path).unwrap();
        rustix::fs::fsetxattr(&file, name, value, rustix::fs::XattrFlags::empty()).is_ok()
    }

    #[test]
    fn a_copy_keeps_extended_attributes() {
        let dir = scratch("xattr");
        std::fs::create_dir_all(dir.join("folder")).unwrap();
        std::fs::write(dir.join("folder/download.pdf"), "data").unwrap();
        let origin = b"https://example.org/download.pdf";
        if !set_attribute(
            &dir.join("folder/download.pdf"),
            "user.xdg.origin.url",
            origin,
        ) || !set_attribute(&dir.join("folder"), "user.tag", b"blue")
        {
            eprintln!("this disk keeps no extended attributes: nothing to check");
            std::fs::remove_dir_all(&dir).unwrap();
            return;
        }

        copy_tree(&dir.join("folder"), &dir.join("copy")).unwrap();
        assert_eq!(
            attribute(&dir.join("copy/download.pdf"), "user.xdg.origin.url").as_deref(),
            Some(&origin[..]),
            "a file keeps where it came from"
        );
        assert_eq!(
            attribute(&dir.join("copy"), "user.tag").as_deref(),
            Some(&b"blue"[..]),
            "a folder keeps its attributes too"
        );
        assert_eq!(
            std::fs::read(dir.join("copy/download.pdf")).unwrap(),
            b"data"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A file of `megabytes` with data only in its first and its middle megabyte, and a hole at the end.
    fn sparse_file(path: &Path, megabytes: u64) {
        use std::os::unix::fs::FileExt;
        let file = std::fs::File::create(path).unwrap();
        file.write_all_at(&[1; 1 << 20], 0).unwrap();
        file.write_all_at(&[2; 1 << 20], (megabytes / 2) << 20)
            .unwrap();
        file.set_len(megabytes << 20).unwrap();
    }

    fn allocated(path: &Path) -> u64 {
        path.metadata().unwrap().blocks() * 512
    }

    #[test]
    fn a_copy_keeps_the_holes_of_a_sparse_file() {
        let dir = scratch("sparse");
        sparse_file(&dir.join("disk.img"), 256);
        if allocated(&dir.join("disk.img")) > 16 << 20 {
            eprintln!("this disk has no holes: nothing to check");
            std::fs::remove_dir_all(&dir).unwrap();
            return;
        }

        copy_tree(&dir.join("disk.img"), &dir.join("copy.img")).unwrap();
        let (a, b) = (dir.join("disk.img"), dir.join("copy.img"));
        assert_eq!(b.metadata().unwrap().len(), 256 << 20);
        assert!(
            allocated(&b) < 16 << 20,
            "the copy grew to {}",
            allocated(&b)
        );
        assert!(std::fs::read(&a).unwrap() == std::fs::read(&b).unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_copy_goes_on_by_hand_where_the_kernel_will_not_copy() {
        use std::os::unix::fs::{FileExt, OpenOptionsExt};
        let dir = scratch("by-hand");
        sparse_file(&dir.join("disk.img"), 64);
        let source = std::fs::File::open(dir.join("disk.img")).unwrap();
        let length = source.metadata().unwrap().len();
        let hole_free = allocated(&dir.join("disk.img")) < 16 << 20;

        // Told not to use it, and with a target the kernel refuses (opened to append: EBADF).
        let plain = std::fs::File::create(dir.join("plain.img")).unwrap();
        copy_data(&source, &plain, length, false, &mut Tracker::quiet()).unwrap();
        let refused = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .custom_flags(0)
            .open(dir.join("refused.img"))
            .unwrap();
        assert!(
            rustix::fs::copy_file_range(&source, None, &refused, None, 4096).is_err(),
            "the kernel takes no append-only target"
        );
        // The failure of the kernel's copy is what switches to the read and write: a file from the start.
        std::fs::write(dir.join("dense.bin"), vec![7u8; 3 << 20]).unwrap();
        let dense = std::fs::File::open(dir.join("dense.bin")).unwrap();
        copy_data(&dense, &refused, 3 << 20, true, &mut Tracker::quiet()).unwrap();

        let want = std::fs::read(dir.join("disk.img")).unwrap();
        assert!(std::fs::read(dir.join("plain.img")).unwrap() == want);
        if hole_free {
            assert!(
                allocated(&dir.join("plain.img")) < 16 << 20,
                "holes stay holes by hand too"
            );
        }
        assert!(std::fs::read(dir.join("refused.img")).unwrap() == vec![7u8; 3 << 20]);
        let mut first = [0u8; 4];
        std::fs::File::open(dir.join("plain.img"))
            .unwrap()
            .read_exact_at(&mut first, 0)
            .unwrap();
        assert_eq!(first, [1; 4]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_atomic_write_follows_a_link_and_keeps_the_mode() {
        let dir = scratch("link-mode");
        std::fs::create_dir_all(dir.join("dotfiles")).unwrap();
        let real = dir.join("dotfiles/power.toml");
        std::fs::write(&real, "old").unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink("dotfiles/power.toml", dir.join("power.toml")).unwrap();

        write_atomically(&dir.join("power.toml"), b"new").unwrap();
        // Still a link, to the file that now holds the change, which is still private.
        assert!(
            dir.join("power.toml")
                .symlink_metadata()
                .unwrap()
                .is_symlink()
        );
        assert_eq!(std::fs::read(&real).unwrap(), b"new");
        assert_eq!(real.metadata().unwrap().mode() & 0o777, 0o600);

        // A link to a file that isn't there yet makes that file.
        std::os::unix::fs::symlink("dotfiles/new.toml", dir.join("new.toml")).unwrap();
        write_atomically(&dir.join("new.toml"), b"made").unwrap();
        assert!(
            dir.join("new.toml")
                .symlink_metadata()
                .unwrap()
                .is_symlink()
        );
        assert_eq!(
            std::fs::read(dir.join("dotfiles/new.toml")).unwrap(),
            b"made"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn concurrent_atomic_writes_each_end_in_a_whole_file_and_leave_no_temporaries() {
        let dir = scratch("atomic");
        let file = dir.join("theme.toml");
        let writers: Vec<_> = (0..8u8)
            .map(|id| {
                let file = file.clone();
                std::thread::spawn(move || {
                    // Big enough that a shared temporary would be seen half written.
                    let contents = vec![b'a' + id; 256 * 1024];
                    for _ in 0..40 {
                        write_atomically(&file, &contents).unwrap();
                    }
                })
            })
            .collect();
        for writer in writers {
            writer.join().unwrap();
        }
        let text = std::fs::read(&file).unwrap();
        assert_eq!(text.len(), 256 * 1024);
        assert!(
            text.iter().all(|byte| *byte == text[0]),
            "a mix of two writes"
        );
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["theme.toml"], "left behind: {names:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn free_names_keep_the_extension() {
        let dir = scratch("free");
        assert_eq!(free_name(&dir, "photo.jpg"), dir.join("photo.jpg"));
        std::fs::write(dir.join("photo.jpg"), "").unwrap();
        std::fs::write(dir.join("photo 2.jpg"), "").unwrap();
        assert_eq!(free_name(&dir, "photo.jpg"), dir.join("photo 3.jpg"));
        std::fs::create_dir(dir.join("untitled folder")).unwrap();
        assert_eq!(
            free_name(&dir, "untitled folder"),
            dir.join("untitled folder 2")
        );
        assert_eq!(free_name(&dir, ".bashrc"), dir.join(".bashrc"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn copies_trees_with_links() {
        let dir = scratch("copy");
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        std::fs::write(dir.join("a/b/file"), "text").unwrap();
        std::os::unix::fs::symlink("b/file", dir.join("a/link")).unwrap();
        copy_tree(&dir.join("a"), &dir.join("c")).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("c/b/file")).unwrap(),
            "text"
        );
        assert_eq!(
            std::fs::read_link(dir.join("c/link")).unwrap(),
            Path::new("b/file")
        );
        move_tree(&dir.join("c"), &dir.join("d")).unwrap();
        assert!(dir.join("d/b/file").exists() && !dir.join("c").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn trash_and_restore() {
        let dir = scratch("trash");
        let home = dir.join("data/Trash");
        let file = dir.join("notes 100%.md");
        std::fs::write(&file, "keep me").unwrap();
        let first = trash_item(&file, "2026-10-17T18:30:00", &home).unwrap();
        assert!(!file.exists() && first.path.exists());
        let info =
            std::fs::read_to_string(dir.join("data/Trash/info/notes 100%.md.trashinfo")).unwrap();
        assert!(info.contains("notes%20100%25.md"), "{info}");

        // A second file of the same name gets a numbered slot.
        std::fs::write(&file, "second").unwrap();
        trash_item(&file, "2026-10-17T18:31:00", &home).unwrap();
        let items = trashed_in(&home, &[]);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].original, file);
        assert_eq!(items[0].path.file_name().unwrap(), "notes 100% 2.md");

        assert_eq!(restore(&items[1]).unwrap(), file);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "keep me");
        delete(&items[0]).unwrap();
        assert!(trashed_in(&home, &[]).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_leftover_in_the_trash_without_an_info_file_does_not_block_the_name() {
        let dir = scratch("orphan");
        let home = dir.join("Trash");
        std::fs::create_dir_all(home.join("files")).unwrap();
        std::fs::create_dir_all(home.join("info")).unwrap();
        std::fs::write(home.join("files/x.txt"), "orphan").unwrap();
        std::fs::write(dir.join("x.txt"), "mine").unwrap();
        let item = trash_item(&dir.join("x.txt"), "2026-10-17T18:30:00", &home).unwrap();
        assert_eq!(item.path, home.join("files/x 2.txt"));
        assert_eq!(std::fs::read(home.join("files/x.txt")).unwrap(), b"orphan");
        assert!(home.join("info/x 2.txt.trashinfo").exists());
        assert!(!home.join("info/x.txt.trashinfo").exists());
        assert_eq!(restore(&item).unwrap(), dir.join("x.txt"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn numbering_keeps_compound_extensions() {
        let numbered = |name: &str| numbered(OsStr::new(name), 2).into_string().unwrap();
        assert_eq!(numbered("x.tar.gz"), "x 2.tar.gz");
        assert_eq!(numbered("x.TAR.xz"), "x 2.TAR.xz");
        assert_eq!(numbered("x.tar"), "x 2.tar");
        assert_eq!(numbered("photo.jpg"), "photo 2.jpg");
        assert_eq!(numbered("a.b.c"), "a.b 2.c");
        assert_eq!(numbered(".bashrc"), ".bashrc 2");
        assert_eq!(numbered(".tar.gz"), ".tar 2.gz");
        assert_eq!(numbered("notes"), "notes 2");
        let dir = scratch("compound");
        std::fs::write(dir.join("x.tar.gz"), "").unwrap();
        assert_eq!(free_name(&dir, "x.tar.gz"), dir.join("x 2.tar.gz"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn odd_name() -> OsString {
        OsString::from_vec(b"bad\xff\xfebytes.bin".to_vec())
    }

    #[test]
    fn a_name_that_is_not_utf8_survives_copy_trash_and_restore() {
        let dir = scratch("bytes");
        let home = dir.join("Trash");
        let original = dir.join(odd_name());
        std::fs::write(&original, "payload").unwrap();

        let copy = free_name_os(&dir, &odd_name());
        assert_eq!(
            copy.file_name().unwrap().as_bytes(),
            b"bad\xff\xfebytes 2.bin"
        );
        copy_tree(&original, &copy).unwrap();
        assert_eq!(std::fs::read(&copy).unwrap(), b"payload");

        let trashed = trash_item(&copy, "2026-10-17T18:30:00", &home).unwrap();
        assert_eq!(trashed.path.file_name().unwrap(), copy.file_name().unwrap());
        assert!(!copy.exists());
        let listed = trashed_in(&home, &[]);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].original, copy);

        let back = restore(&listed[0]).unwrap();
        assert_eq!(back.as_os_str().as_bytes(), copy.as_os_str().as_bytes());
        assert_eq!(std::fs::read(&back).unwrap(), b"payload");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn mkfifo(path: &Path) {
        let status = std::process::Command::new("mkfifo")
            .arg(path)
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn a_tree_holding_a_fifo_copies_the_rest_and_reports_the_fifo() {
        let dir = scratch("fifo");
        std::fs::create_dir_all(dir.join("src/inner")).unwrap();
        std::fs::write(dir.join("src/a.txt"), "a").unwrap();
        std::fs::write(dir.join("src/inner/b.txt"), "b").unwrap();
        mkfifo(&dir.join("src/inner/pipe"));
        let started = Instant::now();
        let mut tracker = Tracker::quiet();
        copy_item(&dir.join("src"), &dir.join("copy"), &mut tracker).unwrap();
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(tracker.skipped, [dir.join("src/inner/pipe")]);
        assert!(tracker.errors.is_empty());
        assert_eq!(std::fs::read(dir.join("copy/inner/b.txt")).unwrap(), b"b");
        assert!(!dir.join("copy/inner/pipe").exists());
        // The strict wrapper counts it as a failure, with nothing left behind.
        assert!(copy_tree(&dir.join("src"), &dir.join("strict")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_fifo_copied_alone_is_skipped_without_an_empty_copy() {
        let dir = scratch("fifo-alone");
        mkfifo(&dir.join("pipe"));
        let mut tracker = Tracker::quiet();
        copy_item(&dir.join("pipe"), &dir.join("pipe 2"), &mut tracker).unwrap();
        assert_eq!(tracker.skipped, [dir.join("pipe")]);
        assert!(dir.join("pipe 2").symlink_metadata().is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// F3: while a copy runs, its real name is free and only a hidden part exists, so a copy cut short by a
    /// closed app or a pulled drive never leaves half a file under the name the user sees.
    #[test]
    fn a_copy_in_progress_is_never_under_its_real_name() {
        let dir = scratch("part");
        std::fs::create_dir_all(dir.join("src/sub")).unwrap();
        for name in ["one", "sub/two"] {
            std::fs::write(dir.join("src").join(name), vec![7u8; 900 * 1024]).unwrap();
        }
        let (target, seen) = (dir.join("copy"), std::cell::RefCell::new(Vec::new()));
        let mut look = |progress: &Progress| {
            if progress.bytes > 0 {
                let names: Vec<String> = std::fs::read_dir(&dir)
                    .unwrap()
                    .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                    .collect();
                seen.borrow_mut()
                    .push((target.symlink_metadata().is_ok(), names));
            }
        };
        let mut tracker = Tracker::new(None, Some(&mut look));
        copy_item(&dir.join("src"), &target, &mut tracker).unwrap();
        let seen = seen.into_inner();
        assert!(!seen.is_empty());
        for (real_name_there, names) in &seen {
            assert!(
                !real_name_there,
                "the real name was there mid-copy: {names:?}"
            );
            assert!(
                names.iter().any(|name| name == ".copy.autark-part"),
                "{names:?}"
            );
        }
        // Done: the real name, whole, and no part left.
        assert_eq!(
            std::fs::read(target.join("sub/two")).unwrap().len(),
            900 * 1024
        );
        assert!(dir.join(".copy.autark-part").symlink_metadata().is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_cancelled_copy_leaves_no_part_behind() {
        let dir = scratch("part-cancel");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/one"), vec![7u8; 900 * 1024]).unwrap();
        let flag = AtomicBool::new(false);
        let mut raise = |progress: &Progress| {
            if progress.bytes > 0 {
                flag.store(true, Ordering::Relaxed);
            }
        };
        let mut tracker = Tracker::new(Some(&flag), Some(&mut raise));
        assert!(copy_item(&dir.join("src"), &dir.join("copy"), &mut tracker).is_err());
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, [OsString::from("src")]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// F18: `~/link` points to `~/A`; copying `~/A` into `~/link` is copying it into itself.
    #[test]
    fn a_folder_reached_through_a_link_is_still_itself() {
        let dir = scratch("within-link");
        std::fs::create_dir_all(dir.join("A/inner")).unwrap();
        std::os::unix::fs::symlink(dir.join("A"), dir.join("link")).unwrap();
        assert!(is_within(&dir.join("link"), &dir.join("A")));
        assert!(is_within(&dir.join("link/inner"), &dir.join("A")));
        // The link itself copied into the folder it points to is only a link.
        assert!(!is_within(&dir.join("A"), &dir.join("link")));
        assert!(!is_within(&dir.join("B"), &dir.join("A")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// F10: a folder without write permission (a Go module cache) can still be removed.
    #[test]
    fn a_read_only_folder_can_be_removed() {
        let dir = scratch("read-only");
        std::fs::create_dir_all(dir.join("cache/mod/inner")).unwrap();
        std::fs::write(dir.join("cache/mod/inner/a.go"), "x").unwrap();
        for folder in ["cache/mod/inner", "cache/mod", "cache"] {
            std::fs::set_permissions(dir.join(folder), std::fs::Permissions::from_mode(0o555))
                .unwrap();
        }
        remove_tree(&dir.join("cache")).unwrap();
        assert!(dir.join("cache").symlink_metadata().is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_mount_table_s_escapes_are_read() {
        assert_eq!(unoctal(br"/media/ada/My\040Stick"), b"/media/ada/My Stick");
        assert_eq!(unoctal(b"/tmp"), b"/tmp");
        assert!(mount_points().contains(&PathBuf::from("/")));
    }

    /// F19 and F20: a file trashed on a disk of its own (`/dev/shm` here, as `/tmp` or a stick would be) goes to that
    /// disk's `.Trash-<uid>`, its record holds the path from the top of the disk, and the Trash lists it.
    #[test]
    fn a_file_trashed_on_another_disk_is_listed_and_its_record_is_relative() {
        let shm = Path::new("/dev/shm");
        let home = scratch("other-disk");
        let device = |path: &Path| path.metadata().map(|meta| meta.dev()).ok();
        if device(shm).is_none() || device(shm) == device(&home) {
            std::fs::remove_dir_all(&home).unwrap();
            return;
        }
        let file = shm.join(format!("autark-trash-test-{}", std::process::id()));
        std::fs::write(&file, "x").unwrap();
        let item = trash_item(&file, "2026-12-21T10:00:00", &home.join("Trash")).unwrap();
        assert!(item.path.starts_with(shm.join(format!(".Trash-{}", uid()))));
        let record = std::fs::read_to_string(&item.info).unwrap();
        let name = file.file_name().unwrap().to_string_lossy();
        assert!(record.contains(&format!("\nPath={name}\n")), "{record}");
        assert!(
            trashed(&[])
                .iter()
                .any(|found| found.path == item.path && found.original == file)
        );
        delete(&item).unwrap();
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn cancelling_mid_copy_leaves_no_partial_target() {
        let dir = scratch("cancel");
        std::fs::create_dir_all(dir.join("src/sub")).unwrap();
        for name in ["one", "sub/two", "sub/three"] {
            std::fs::write(dir.join("src").join(name), vec![7u8; 600 * 1024]).unwrap();
        }
        let flag = AtomicBool::new(false);
        // Pull the flag as soon as the first bytes are in, so the first file is half written.
        let mut raise = |progress: &Progress| {
            if progress.bytes > 0 {
                flag.store(true, Ordering::Relaxed);
            }
        };
        let mut tracker = Tracker::new(Some(&flag), Some(&mut raise));
        let result = copy_item(&dir.join("src"), &dir.join("copy"), &mut tracker);
        assert!(result.is_err() && tracker.cancelled);
        assert!(dir.join("copy").symlink_metadata().is_err());
        assert!(dir.join("src/one").exists());

        // Already cancelled: a single file never gets made.
        let mut tracker = Tracker::new(Some(&flag), None);
        assert!(copy_item(&dir.join("src/one"), &dir.join("one 2"), &mut tracker).is_err());
        assert!(dir.join("one 2").symlink_metadata().is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn progress_counts_bytes_and_items_and_ends_complete() {
        let dir = scratch("progress");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a"), vec![1u8; 300_000]).unwrap();
        std::fs::write(dir.join("src/b"), b"bb").unwrap();
        let (bytes, items) = measure(&[dir.join("src")]);
        assert_eq!((bytes, items), (300_002, 3));
        let mut last = Progress::default();
        let mut watch = |progress: &Progress| last = progress.clone();
        let mut tracker = Tracker::new(None, Some(&mut watch));
        tracker.set_totals(bytes, items);
        copy_item(&dir.join("src"), &dir.join("copy"), &mut tracker).unwrap();
        tracker.finish();
        drop(tracker);
        assert_eq!((last.bytes, last.items), (bytes, items));
        assert_eq!((last.total_bytes, last.total_items), (bytes, items));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_sparse_file_counts_its_holes_as_done() {
        let dir = scratch("sparse-progress");
        sparse_file(&dir.join("disk.img"), 128);
        let (bytes, items) = measure(&[dir.join("disk.img")]);
        assert_eq!((bytes, items), (128 << 20, 1));
        let mut last = Progress::default();
        let mut watch = |progress: &Progress| last = progress.clone();
        let mut tracker = Tracker::new(None, Some(&mut watch));
        tracker.set_totals(bytes, items);
        copy_item(&dir.join("disk.img"), &dir.join("copy.img"), &mut tracker).unwrap();
        tracker.finish();
        drop(tracker);
        assert_eq!(
            (last.bytes, last.total_bytes),
            (128 << 20, 128 << 20),
            "the strip ends full, not at the {} MB of data",
            last.bytes >> 20
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_that_got_shorter_is_not_padded() {
        let dir = scratch("shrunk");
        std::fs::write(dir.join("a"), vec![5u8; 1000]).unwrap();
        let source = std::fs::File::open(dir.join("a")).unwrap();
        let target = std::fs::File::create(dir.join("b")).unwrap();
        // Told it is 5000 long, as it was when the copy began.
        copy_data(&source, &target, 5000, true, &mut Tracker::quiet()).unwrap();
        assert_eq!(std::fs::read(dir.join("b")).unwrap(), vec![5u8; 1000]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_that_says_it_is_empty_is_read_to_its_end() {
        let dir = scratch("pseudo");
        let Ok(text) = std::fs::read("/proc/version") else {
            return;
        };
        assert_eq!(Path::new("/proc/version").metadata().unwrap().len(), 0);
        copy_tree(Path::new("/proc/version"), &dir.join("version")).unwrap();
        assert_eq!(std::fs::read(dir.join("version")).unwrap(), text);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn missing_permissions_support_is_not_an_error() {
        assert!(ignore_unsupported(Err(io::Error::from_raw_os_error(1))).is_ok());
        assert!(ignore_unsupported(Err(io::Error::from_raw_os_error(95))).is_ok());
        assert!(ignore_unsupported(Err(io::Error::from_raw_os_error(13))).is_err());
        assert!(ignore_unsupported(Ok(())).is_ok());
    }

    /// Another folder on another disk, if the machine has one handy (tmpfs mounts count).
    fn other_disk(name: &str, with: &Path) -> Option<PathBuf> {
        let dir = Path::new("/dev/shm").join(format!("autark-files-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).ok()?;
        if same_disk(&dir, with) {
            let _ = std::fs::remove_dir_all(&dir);
            return None;
        }
        Some(dir)
    }

    #[test]
    fn a_move_to_another_disk_removes_the_source_only_after_the_copy() {
        let dir = scratch("exdev");
        let Some(far) = other_disk("exdev", &dir) else {
            return;
        };
        std::fs::create_dir_all(dir.join("src/inner")).unwrap();
        std::fs::write(dir.join("src/inner/a"), "a").unwrap();
        assert!(!same_disk(&dir.join("src"), &far));
        move_tree(&dir.join("src"), &far.join("src")).unwrap();
        assert!(dir.join("src").symlink_metadata().is_err());
        assert_eq!(std::fs::read(far.join("src/inner/a")).unwrap(), b"a");

        // A tree with a FIFO can't be moved across: the source stays whole, nothing is left over.
        std::fs::create_dir_all(dir.join("odd")).unwrap();
        std::fs::write(dir.join("odd/a"), "a").unwrap();
        mkfifo(&dir.join("odd/pipe"));
        assert!(move_tree(&dir.join("odd"), &far.join("odd")).is_err());
        assert!(dir.join("odd/a").exists() && dir.join("odd/pipe").exists());
        assert!(far.join("odd").symlink_metadata().is_err());
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&far).unwrap();
    }

    #[test]
    fn a_failed_copy_never_removes_what_was_already_at_the_target() {
        let dir = scratch("keep-target");
        std::fs::write(dir.join("a"), "new").unwrap();
        std::fs::write(dir.join("taken"), "mine").unwrap();
        // The target exists, or the source doesn't: neither may cost the target.
        let mut tracker = Tracker::quiet();
        let err = copy_item(&dir.join("a"), &dir.join("taken"), &mut tracker).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert!(copy_item(&dir.join("missing"), &dir.join("taken"), &mut tracker).is_err());
        assert_eq!(std::fs::read(dir.join("taken")).unwrap(), b"mine");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_that_changed_since_it_was_looked_at_is_not_copied() {
        let dir = scratch("swapped");
        std::fs::write(dir.join("a"), "a").unwrap();
        std::fs::write(dir.join("b"), "b").unwrap();
        std::os::unix::fs::symlink("b", dir.join("link")).unwrap();
        let (mut tracker, mut made) = (Tracker::quiet(), false);
        // Another file than the one that was looked at.
        let seen = dir.join("b").symlink_metadata().unwrap();
        let err = copy_file(
            &dir.join("a"),
            &dir.join("out"),
            &seen,
            &mut tracker,
            &mut made,
        );
        assert!(err.is_err() && !made && !dir.join("out").exists());
        // A link where a file was: not followed.
        let seen = dir.join("a").symlink_metadata().unwrap();
        let err = copy_file(
            &dir.join("link"),
            &dir.join("out"),
            &seen,
            &mut tracker,
            &mut made,
        );
        assert!(err.is_err() && !made && !dir.join("out").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_move_never_replaces_a_name_that_is_taken() {
        let dir = scratch("noreplace");
        std::fs::write(dir.join("a"), "a").unwrap();
        std::fs::write(dir.join("taken"), "mine").unwrap();
        let mut tracker = Tracker::quiet();
        let err = move_item(&dir.join("a"), &dir.join("taken"), &mut tracker).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(dir.join("taken")).unwrap(), b"mine");
        assert_eq!(std::fs::read(dir.join("a")).unwrap(), b"a");

        std::fs::create_dir_all(dir.join("d")).unwrap();
        std::fs::create_dir_all(dir.join("full")).unwrap();
        std::fs::write(dir.join("full/x"), "x").unwrap();
        assert!(move_item(&dir.join("d"), &dir.join("full"), &mut tracker).is_err());
        assert!(dir.join("d").exists() && dir.join("full/x").exists());

        move_item(&dir.join("a"), &dir.join("free"), &mut tracker).unwrap();
        assert_eq!(std::fs::read(dir.join("free")).unwrap(), b"a");
        assert!(!dir.join("a").exists());
        // A link moves as a link.
        std::os::unix::fs::symlink("free", dir.join("l")).unwrap();
        move_item(&dir.join("l"), &dir.join("l2"), &mut tracker).unwrap();
        assert_eq!(
            std::fs::read_link(dir.join("l2")).unwrap(),
            Path::new("free")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_move_across_disks_says_when_only_the_removal_failed() {
        let dir = scratch("leftover");
        let Some(far) = other_disk("leftover", &dir) else {
            return;
        };
        let locked = dir.join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::write(locked.join("f"), "f").unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).unwrap();
        let mut tracker = Tracker::quiet();
        let result = move_item(&locked.join("f"), &far.join("f"), &mut tracker);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
        // Root may remove it after all.
        if let Err(error) = result {
            assert!(error.to_string().contains("is complete"), "{error}");
            assert!(tracker.leftover);
            assert_eq!(std::fs::read(far.join("f")).unwrap(), b"f");
        }
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&far).unwrap();
    }

    #[test]
    fn a_disk_with_no_trash_gives_no_trash_here() {
        let dir = scratch("notrash");
        if uid() == 0 {
            // Root may write anywhere.
            return;
        }
        let locked = dir.join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).unwrap();
        let file = dir.join("file");
        std::fs::write(&file, "x").unwrap();
        let result = trash_item(&file, "2026-10-17T18:30:00", &locked.join("Trash"));
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            matches!(result, Err(TrashError::NoTrashHere(_))),
            "{result:?}"
        );
        assert!(file.exists(), "the file stays where it was");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn renames_refuse_a_taken_name_but_allow_another_spelling() {
        let dir = scratch("rename");
        std::fs::write(dir.join("readme"), "r").unwrap();
        std::fs::write(dir.join("other"), "o").unwrap();
        let taken = rename(&dir.join("readme"), &dir.join("other")).unwrap_err();
        assert_eq!(taken.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(dir.join("other")).unwrap(), b"o");

        // On a disk that ignores case, `README` is the same file as `readme`. A hard link stands in.
        std::fs::hard_link(dir.join("readme"), dir.join("README")).unwrap();
        rename(&dir.join("readme"), &dir.join("README")).unwrap();
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert!(names.contains(&OsString::from("README")), "{names:?}");
        assert!(!names.contains(&OsString::from("readme")), "{names:?}");
        assert_eq!(names.len(), 2, "{names:?}");

        // Two different names for one file that aren't spellings of each other stay refused.
        std::fs::hard_link(dir.join("README"), dir.join("linked")).unwrap();
        assert!(rename(&dir.join("README"), &dir.join("linked")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
