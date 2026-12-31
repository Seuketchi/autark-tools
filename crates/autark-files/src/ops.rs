//! File operations, run off the main thread. Names never clash: a copy or move into a folder
//! that already has the name gets "name 2", as Notes names new notes.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use autark_common::files::{self, Progress, Tracker, TrashError, Trashed};

pub enum Op {
    Copy(Vec<PathBuf>, PathBuf),
    Move(Vec<PathBuf>, PathBuf),
    /// The paths and the local time for the `.trashinfo` files.
    Trash(Vec<PathBuf>, String),
    Restore(Vec<Trashed>),
    Delete(Vec<Trashed>),
    /// Pack these, which share a folder, into a zip beside them, or a `tar.gz` when set (see `autark-archive`).
    Compress(Vec<PathBuf>, bool),
    /// Unpack each of these archives beside itself.
    Extract(Vec<PathBuf>),
    /// Give the file a new name in its folder. A change of case alone works on any disk.
    Rename(PathBuf, OsString),
    /// Delete these for good, with no Trash (Delete Immediately, and a disk that has no Trash).
    Remove(Vec<PathBuf>),
    /// Try again what did not go the last time (see [`Done::again`]).
    Again(Again),
}

/// What a copy or move left undone, and how to try just that again.
#[derive(Clone, Debug, PartialEq)]
pub struct Again {
    /// It was a move: a source goes only once it is whole where it was going.
    pub moving: bool,
    items: Vec<Item>,
    /// Folders a merged move could not take away, because something in them stayed.
    folders: Vec<PathBuf>,
}

/// One source that did not go.
#[derive(Clone, Debug, PartialEq)]
struct Item {
    source: PathBuf,
    /// The folder it was going into.
    into: PathBuf,
    how: How,
}

#[derive(Clone, Debug, PartialEq)]
enum How {
    /// Nothing of it is there: copy or move it, with the answer its name was given.
    Place(Clash),
    /// A copy of a folder that is there only in part: put in what is missing from `target`. `failed` are the
    /// sources inside it that did not go.
    Fill {
        target: PathBuf,
        failed: Vec<PathBuf>,
    },
}

impl Again {
    /// The sources that did not go.
    #[cfg(test)]
    pub fn sources(&self) -> impl Iterator<Item = &Path> {
        self.items.iter().map(|item| item.source.as_path())
    }
}

/// What to do when a copy or move finds the name already taken in the folder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Clash {
    /// Put the new one beside it as "name 2" (the default).
    #[default]
    KeepBoth,
    /// Put the new one in its place. The old one is removed only once the new one is in.
    Replace,
    /// Leave the new one out.
    Skip,
    /// A folder goes into the folder of that name, and what is in it goes in with it; a file that is already there
    /// is replaced as under `Replace` (the old one goes to the Trash). Anything that isn't a folder on both sides is
    /// replaced.
    Merge,
}

/// How a run behaves: set per call.
#[derive(Default)]
pub struct Options<'a> {
    pub clash: Clash,
    /// What to do with particular sources, instead of `clash`: the answers to "already exists", one for each.
    pub choices: &'a [(PathBuf, Clash)],
    /// Stops the run, between files and between chunks of a big one, when set.
    pub cancel: Option<&'a AtomicBool>,
    /// Told how far it has got, a few times a second.
    pub progress: Option<&'a mut dyn FnMut(&Progress)>,
    /// The home Trash to use instead of `$XDG_DATA_HOME/Trash`.
    pub home_trash: Option<&'a Path>,
}

/// What it takes to take an operation back.
#[derive(Clone, Debug, PartialEq)]
pub enum Undo {
    /// Move `to` back to `from`. Covers moves, renames and putting a file back from the Trash.
    Moved { from: PathBuf, to: PathBuf },
    /// Something new was made (a copy, an archive, an unpacked folder): undo sends it to the Trash.
    Created { path: PathBuf },
    /// Put it back from the Trash.
    Trashed(Trashed),
}

#[derive(Default, Debug)]
pub struct Done {
    /// For the status bar.
    pub message: String,
    /// Where each item ended up, to select them afterwards (or to undo a trash).
    pub results: Vec<PathBuf>,
    pub errors: Vec<String>,
    /// How to take it back, in the order it was done. Replaced files and Delete can't be.
    pub undo: Vec<Undo>,
    /// FIFOs, sockets and devices left out of a copy or move.
    pub skipped: Vec<PathBuf>,
    /// Sources left out because the name was taken and the policy was `Skip`.
    pub clashed: Vec<PathBuf>,
    /// Files that couldn't be trashed because their disk has no Trash: they can only be deleted.
    pub no_trash: Vec<PathBuf>,
    /// Stopped by the cancel flag; `results` is what was finished before.
    pub cancelled: bool,
    /// The sources of a copy or move that did not go, to try again; none once all went, and after a cancel.
    pub again: Option<Again>,
    /// What was done otherwise than asked, though nothing failed: a replaced file that had to be kept beside.
    pub notes: Vec<String>,
    /// The first thing that failed, as "name: why".
    pub why: Option<String>,
}

#[cfg(test)]
thread_local! {
    /// Makes keeping a replaced file beside the new one fail, which no real disk does on cue. Runs first, with the
    /// folder.
    static KEEP_FAILS: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
    /// Makes a replace swap its two files by two renames, as on a disk that can't exchange two names, and runs
    /// between them with the name that is free just then.
    static BETWEEN: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
}

/// Which way the policy sends a drag: Ctrl copies, Shift moves, and otherwise it moves on the same
/// disk and copies to another, so a drag to a stick never takes the original away.
pub fn drag_op(paths: Vec<PathBuf>, into: PathBuf, ctrl: bool, shift: bool) -> Op {
    if ctrl || (!shift && !paths.iter().all(|path| files::same_disk(path, &into))) {
        Op::Copy(paths, into)
    } else {
        Op::Move(paths, into)
    }
}

fn name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// "3 items" or "“plan.md”".
fn things(paths: &[PathBuf]) -> String {
    match paths {
        [one] => format!("“{}”", name(one)),
        _ => format!("{} items", paths.len()),
    }
}

/// Whether `path` is named like something `autark-archive` can unpack.
pub fn is_archive(path: &Path) -> bool {
    let name = name(path).to_lowercase();
    [
        ".zip", ".tar", ".tar.gz", ".tgz", ".tar.bz2", ".tbz2", ".tar.xz", ".txz", ".tar.zst",
        ".7z", ".rar", ".jar",
    ]
    .iter()
    .any(|ext| name.len() > ext.len() && name.ends_with(ext))
}

#[cfg(test)]
thread_local! {
    /// The `autark-archive` the tests run: the one just built, not the one installed.
    static ARCHIVE_TOOL: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

fn archive_program() -> OsString {
    #[cfg(test)]
    if let Some(tool) = ARCHIVE_TOOL.with(|tool| tool.borrow().clone()) {
        return tool.into_os_string();
    }
    OsString::from("autark-archive")
}

/// Runs `autark-archive … --progress` as a child: its progress goes into `tracker` (on top of the bytes it
/// already has), and when the run is cancelled it is told to stop, which it does leaving nothing half made. Returns
/// the paths it printed (what it made, kept even when part of the job failed) and what it complained of.
fn archive_tool(args: &[&OsStr], tracker: &mut Tracker) -> (Vec<PathBuf>, Vec<String>) {
    use std::io::{BufRead, Read, Write};
    use std::os::unix::ffi::OsStringExt;
    use std::process::{Command, Stdio};
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::{Duration, Instant};

    let mut child = match Command::new(archive_program())
        .args(args)
        .arg("--progress")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(err) => return (Vec::new(), vec![format!("autark-archive: {err}")]),
    };
    let (send, lines) = std::sync::mpsc::channel::<Vec<u8>>();
    let stdout = child.stdout.take();
    let out_reader = std::thread::spawn(move || {
        if let Some(stdout) = stdout {
            for line in std::io::BufReader::new(stdout)
                .split(b'\n')
                .map_while(Result::ok)
            {
                if send.send(line).is_err() {
                    break;
                }
            }
        }
    });
    // Read beside it, so a lot of complaints can't block the tool.
    let stderr = child.stderr.take();
    let err_reader = std::thread::spawn(move || {
        let mut text = Vec::new();
        if let Some(mut stderr) = stderr {
            let _ = stderr.read_to_end(&mut text);
        }
        text
    });
    let (base, base_total) = (tracker.progress.bytes, tracker.progress.total_bytes);
    let mut made = Vec::new();
    // When it was told to stop: given a while to clean up, then killed.
    let mut told: Option<Instant> = None;
    loop {
        match lines.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => {
                let text = String::from_utf8_lossy(&line);
                let numbers: Option<(u64, u64)> = text.strip_prefix("progress ").and_then(|rest| {
                    let (done, total) = rest.split_once(' ')?;
                    Some((done.trim().parse().ok()?, total.trim().parse().ok()?))
                });
                if let Some((done, total)) = numbers {
                    tracker.progress.total_bytes = base_total + total;
                    let now = base + done;
                    tracker.advance(now.saturating_sub(tracker.progress.bytes));
                } else if !line.is_empty() {
                    made.push(PathBuf::from(OsString::from_vec(line)));
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if told.is_none() && tracker.check().is_err() {
            if let Some(stdin) = child.stdin.as_mut() {
                let _ = stdin.write_all(b"cancel\n");
                let _ = stdin.flush();
            }
            told = Some(Instant::now());
        }
        if told.is_some_and(|when| when.elapsed() > Duration::from_secs(30)) {
            let _ = child.kill();
        }
    }
    let status = child.wait();
    let _ = out_reader.join();
    let text = err_reader.join().unwrap_or_default();
    let mut errors: Vec<String> = String::from_utf8_lossy(&text)
        .lines()
        .map(|line| {
            line.trim()
                .trim_start_matches("autark-archive: ")
                .to_owned()
        })
        .filter(|line| !line.is_empty() && !(tracker.cancelled && line == "cancelled"))
        .collect();
    if errors.is_empty() && !tracker.cancelled && !status.is_ok_and(|status| status.success()) {
        errors.push("it failed".to_owned());
    }
    (made, errors)
}

fn fail(done: &mut Done, verb: &str, path: &Path, err: &dyn std::fmt::Display) {
    done.why.get_or_insert_with(|| {
        let said = err.to_string();
        let said = said.split(" (os error").next().unwrap_or_default();
        format!("{}: {said}", name(path))
    });
    done.errors
        .push(format!("Couldn't {verb} “{}”: {err}", name(path)));
}

/// Blocks, with the defaults: names kept side by side, no cancel, no progress.
#[cfg(test)]
pub fn run(op: Op) -> Done {
    run_with(op, Options::default())
}

/// Blocks, with a clash policy, a cancel flag and progress.
pub fn run_with(op: Op, options: Options) -> Done {
    let Options {
        clash,
        choices,
        cancel,
        progress,
        home_trash,
    } = options;
    let mut tracker = Tracker::new(cancel, progress);
    let home = home_trash.map_or_else(files::home_trash, Path::to_path_buf);
    let plan = Plan {
        clash,
        choices,
        home: &home,
    };
    // A second try gives back what stayed behind the first time, and may add to it.
    let mut carried = Vec::new();
    let mut done = Done::default();
    let mut results = Vec::new();
    let (succeeded, message) = match op {
        Op::Copy(paths, into) => {
            let (bytes, items) = files::measure(&paths);
            tracker.set_totals(bytes, items);
            match room(&paths, &into, bytes) {
                Err(why) => {
                    done.errors.push(why);
                    none_went(&mut done, &paths, &into, false, &plan);
                }
                Ok(()) => transfer(
                    &paths,
                    &into,
                    false,
                    &plan,
                    &mut tracker,
                    &mut done,
                    &mut results,
                ),
            }
            (results.len(), format!("Copied {}", things(&results)))
        }
        Op::Move(paths, into) => {
            let mut fits = Ok(());
            if paths.iter().all(|path| files::same_disk(path, &into)) {
                tracker.set_totals(0, paths.len());
            } else {
                let (bytes, items) = files::measure(&paths);
                tracker.set_totals(bytes, items);
                fits = room(&paths, &into, bytes);
            }
            match fits {
                Err(why) => {
                    done.errors.push(why);
                    none_went(&mut done, &paths, &into, true, &plan);
                }
                Ok(()) => transfer(
                    &paths,
                    &into,
                    true,
                    &plan,
                    &mut tracker,
                    &mut done,
                    &mut results,
                ),
            }
            (results.len(), format!("Moved {}", things(&results)))
        }
        Op::Trash(paths, now) => {
            tracker.set_totals(0, paths.len());
            let mut moved = Vec::new();
            for path in &paths {
                if tracker.check().is_err() {
                    break;
                }
                match files::trash_item(path, &now, &home) {
                    Ok(item) => {
                        moved.push(path.clone());
                        results.push(item.path.clone());
                        done.undo.push(Undo::Trashed(item));
                        tracker.item_done(path);
                    }
                    Err(err @ TrashError::NoTrashHere(_)) => {
                        done.no_trash.push(path.clone());
                        fail(&mut done, "move to the Trash", path, &err);
                    }
                    Err(err) => fail(&mut done, "move to the Trash", path, &err),
                }
            }
            (
                moved.len(),
                format!("Moved {} to the Trash", things(&moved)),
            )
        }
        Op::Restore(items) => {
            tracker.set_totals(0, items.len());
            for item in &items {
                if tracker.check().is_err() {
                    break;
                }
                match files::restore(item) {
                    Ok(target) => {
                        // Undone by trashing it again, which makes a fresh Trash record for it.
                        done.undo.push(Undo::Created {
                            path: target.clone(),
                        });
                        results.push(target);
                        tracker.item_done(&item.path);
                    }
                    Err(err) => fail(&mut done, "put back", &item.original, &err),
                }
            }
            (results.len(), format!("Put back {}", things(&results)))
        }
        Op::Delete(items) => {
            tracker.set_totals(0, items.len());
            let mut deleted = Vec::new();
            for item in &items {
                if tracker.check().is_err() {
                    break;
                }
                match files::delete(item) {
                    Ok(()) => {
                        deleted.push(item.original.clone());
                        tracker.item_done(&item.path);
                    }
                    Err(err) => fail(&mut done, "delete", &item.original, &err),
                }
            }
            (deleted.len(), format!("Deleted {}", things(&deleted)))
        }
        Op::Compress(paths, tar) => {
            tracker.set_totals(0, 1);
            let mut args: Vec<&OsStr> = vec!["compress".as_ref()];
            if tar {
                args.push("--tar".as_ref());
            }
            args.extend(paths.iter().map(|path| path.as_os_str()));
            let (made, errors) = archive_tool(&args, &mut tracker);
            results = made;
            for err in errors {
                done.errors
                    .push(format!("Couldn't compress {}: {err}", things(&paths)));
            }
            done.undo.extend(
                results
                    .iter()
                    .map(|path| Undo::Created { path: path.clone() }),
            );
            (
                results.len(),
                format!("Compressed {} to {}", things(&paths), things(&results)),
            )
        }
        Op::Extract(paths) => {
            tracker.set_totals(0, paths.len());
            for path in &paths {
                if tracker.check().is_err() {
                    break;
                }
                // What did come out is kept, and each part that didn't is named.
                let (made, errors) =
                    archive_tool(&["extract".as_ref(), path.as_os_str()], &mut tracker);
                results.extend(made);
                for err in errors {
                    fail(&mut done, "extract", path, &err);
                }
                tracker.item_done(path);
            }
            done.undo.extend(
                results
                    .iter()
                    .map(|path| Undo::Created { path: path.clone() }),
            );
            (
                results.len(),
                format!("Extracted {} to {}", things(&paths), things(&results)),
            )
        }
        Op::Remove(paths) => {
            tracker.set_totals(0, paths.len());
            let mut removed = Vec::new();
            for path in &paths {
                if tracker.check().is_err() {
                    break;
                }
                match files::remove_tree(path) {
                    Ok(()) => {
                        removed.push(path.clone());
                        tracker.item_done(path);
                    }
                    Err(err) => fail(&mut done, "delete", path, &err),
                }
            }
            (removed.len(), format!("Deleted {}", things(&removed)))
        }
        Op::Rename(path, new_name) => {
            let target = path.with_file_name(&new_name);
            let bad = new_name.is_empty()
                || new_name == "."
                || new_name == ".."
                || new_name.as_encoded_bytes().contains(&b'/');
            if bad {
                fail(&mut done, "rename", &path, &"that is not a name");
            } else {
                match files::rename(&path, &target) {
                    Ok(()) => {
                        done.undo.push(Undo::Moved {
                            from: path.clone(),
                            to: target.clone(),
                        });
                        results.push(target);
                    }
                    Err(err) => fail(&mut done, "rename", &path, &err),
                }
            }
            (
                results.len(),
                format!(
                    "Renamed “{}” to “{}”",
                    name(&path),
                    new_name.to_string_lossy()
                ),
            )
        }
        Op::Again(again) => {
            let moving = again.moving;
            carried = again.folders.clone();
            try_again(again, &home, &mut tracker, &mut done, &mut results);
            let verb = if moving { "Moved" } else { "Copied" };
            (results.len(), format!("{verb} {}", things(&results)))
        }
    };
    tracker.finish();
    done.cancelled = tracker.cancelled;
    // Folders a merged move left behind go once nothing is in them: `remove_dir` takes nothing else.
    if !done.cancelled && !carried.is_empty() {
        carried.sort_by_key(|folder| std::cmp::Reverse(folder.components().count()));
        carried.retain(|folder| {
            std::fs::remove_dir(folder).is_err() && folder.symlink_metadata().is_ok()
        });
        if let Some(again) = &mut done.again {
            again.folders.append(&mut carried);
        }
    }
    // After a cancel there is nothing to try again, and a folder that stayed is nothing to try by itself.
    if done.cancelled {
        done.again = None;
    }
    done.again = done.again.filter(|again| !again.items.is_empty());
    done.skipped.append(&mut tracker.skipped);
    if succeeded > 0 {
        let mut message = message;
        if !done.skipped.is_empty() {
            message.push_str(&format!(
                " (left out {} that {} not a regular file)",
                things(&done.skipped),
                if done.skipped.len() == 1 { "is" } else { "are" },
            ));
        }
        if !done.clashed.is_empty() {
            message.push_str(&format!(
                " ({} skipped, the name was taken)",
                things(&done.clashed)
            ));
        }
        done.message = message;
    } else if done.cancelled {
        done.message = "Cancelled".to_owned();
    }
    done.results = results;
    done
}

/// Whether `bytes` of `paths` fit into `into`: its disk's free space, and on a FAT drive the file size it takes (under
/// 4 GB). Found before the first byte is written, rather than as one error per file at the end. Fine when it
/// can't be told.
fn room(paths: &[PathBuf], into: &Path, bytes: u64) -> Result<(), String> {
    use gtk::gio;
    use gtk::gio::prelude::*;
    let Ok(info) = gio::File::for_path(into).query_filesystem_info(
        "filesystem::free,filesystem::type",
        None::<&gio::Cancellable>,
    ) else {
        return Ok(());
    };
    if info.has_attribute("filesystem::free") {
        let free = info.attribute_uint64("filesystem::free");
        if bytes > free {
            return Err(format!(
                "There isn't room for it there: it needs {}, and {} is free",
                crate::entry::size(bytes),
                crate::entry::size(free)
            ));
        }
    }
    let fat = info
        .attribute_string("filesystem::type")
        .is_some_and(|kind| matches!(kind.as_str(), "msdos" | "vfat" | "fat"));
    if fat && let Some(big) = paths.iter().find_map(|path| too_big_for_fat(path)) {
        return Err(format!(
            "“{}” is too big for that drive: a FAT drive takes files under 4 GB",
            name(&big)
        ));
    }
    Ok(())
}

/// The first file in `path` (or `path` itself) of 4 GB or more.
fn too_big_for_fat(path: &Path) -> Option<PathBuf> {
    let metadata = path.symlink_metadata().ok()?;
    if metadata.is_dir() {
        std::fs::read_dir(path)
            .ok()?
            .flatten()
            .find_map(|child| too_big_for_fat(&child.path()))
    } else {
        (metadata.is_file() && metadata.len() >= 4 << 30).then(|| path.to_path_buf())
    }
}

/// Notes that `source` did not go into `into`.
fn missed(done: &mut Done, moving: bool, source: &Path, into: &Path, how: How) {
    left(done, moving).items.push(Item {
        source: source.to_path_buf(),
        into: into.to_path_buf(),
        how,
    });
}

/// What is left undone so far.
fn left(done: &mut Done, moving: bool) -> &mut Again {
    done.again.get_or_insert_with(|| Again {
        moving,
        items: Vec::new(),
        folders: Vec::new(),
    })
}

/// The whole run was refused: none of `paths` went.
fn none_went(done: &mut Done, paths: &[PathBuf], into: &Path, moving: bool, plan: &Plan) {
    for path in paths {
        missed(done, moving, path, into, How::Place(plan.answer(path)));
    }
}

/// Copies or moves just what did not go the last time, each with the answer its name was given then.
fn try_again(
    again: Again,
    home: &Path,
    tracker: &mut Tracker,
    done: &mut Done,
    results: &mut Vec<PathBuf>,
) {
    let moving = again.moving;
    let (gone, items): (Vec<_>, Vec<_>) = again.items.into_iter().partition(|item| {
        item.source
            .symlink_metadata()
            .is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound)
    });
    for item in gone {
        done.errors.push(format!(
            "“{}” is gone, so it was left out",
            name(&item.source)
        ));
    }
    let sources: Vec<PathBuf> = items.iter().map(|item| item.source.clone()).collect();
    let near = items
        .iter()
        .all(|item| files::same_disk(&item.source, &item.into));
    let mut bytes = 0;
    if moving && near {
        tracker.set_totals(0, items.len());
    } else {
        let mut count = 0;
        for item in &items {
            let (more_bytes, more_items) = match &item.how {
                How::Place(_) => files::measure(std::slice::from_ref(&item.source)),
                How::Fill { target, .. } => missing(&item.source, target),
            };
            bytes += more_bytes;
            count += more_items;
        }
        tracker.set_totals(bytes, count);
    }
    if let Some(first) = items.first()
        && let Err(why) = room(&sources, &first.into, bytes)
    {
        done.errors.push(why);
        left(done, moving).items.extend(items);
        return;
    }
    for item in items {
        if tracker.check().is_err() {
            break;
        }
        match item.how {
            How::Place(clash) => {
                let plan = Plan {
                    clash,
                    choices: &[],
                    home,
                };
                transfer(
                    std::slice::from_ref(&item.source),
                    &item.into,
                    moving,
                    &plan,
                    tracker,
                    done,
                    results,
                );
            }
            How::Fill { target, failed } => {
                let (gone, failed): (Vec<_>, Vec<_>) = failed.into_iter().partition(|path| {
                    path.symlink_metadata()
                        .is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound)
                });
                for path in gone {
                    done.errors
                        .push(format!("“{}” is gone, so it was left out", name(&path)));
                }
                let mut filling = Filling {
                    failed: &failed,
                    still: Vec::new(),
                    made: Vec::new(),
                };
                fill(&item.source, &target, tracker, done, &mut filling);
                done.undo
                    .extend(filling.made.into_iter().map(|path| Undo::Created { path }));
                if !filling.still.is_empty() {
                    let how = How::Fill {
                        target: target.clone(),
                        failed: filling.still,
                    };
                    missed(done, moving, &item.source, &item.into, how);
                }
                if target.symlink_metadata().is_ok() {
                    results.push(target);
                }
            }
        }
    }
}

/// How much of `source` is not in `target` yet, as `files::measure` counts.
fn missing(source: &Path, target: &Path) -> (u64, usize) {
    if target.symlink_metadata().is_err() {
        return files::measure(&[source.to_path_buf()]);
    }
    if !(is_folder(source) && is_folder(target)) {
        return (0, 0);
    }
    std::fs::read_dir(source)
        .into_iter()
        .flatten()
        .flatten()
        .map(|child| missing(&child.path(), &target.join(child.file_name())))
        .fold((0, 0), |sum, one| (sum.0 + one.0, sum.1 + one.1))
}

/// What [`fill`] is told and finds.
struct Filling<'a> {
    /// The sources that did not go the last time.
    failed: &'a [PathBuf],
    /// Those that did not go this time either.
    still: Vec<PathBuf>,
    /// What was made.
    made: Vec<PathBuf>,
}

/// Puts into `target` what a copy of `source` did not get there. What is there already went, and is left as it is,
/// unless it is in the way of something that did not go: that is said. A link is never written through.
fn fill(
    source: &Path,
    target: &Path,
    tracker: &mut Tracker,
    done: &mut Done,
    filling: &mut Filling,
) {
    if target.symlink_metadata().is_err() {
        let errors = tracker.errors.len();
        let result = files::copy_item(source, target, tracker);
        for (inner, err) in tracker.errors.drain(errors..) {
            fail(done, "copy", &inner, &err);
            filling.still.push(inner);
        }
        match result {
            Ok(()) if target.symlink_metadata().is_ok() => filling.made.push(target.to_path_buf()),
            Ok(()) => {}
            Err(_) if tracker.cancelled => {}
            Err(err) => {
                fail(done, "copy", source, &err);
                filling.still.push(source.to_path_buf());
            }
        }
        return;
    }
    if !(is_folder(source) && is_folder(target)) {
        // Someone else's by now: theirs stays, and ours is still to go.
        if filling.failed.iter().any(|path| path.starts_with(source)) {
            let why = "something else has its name there now, so it was not copied";
            fail(done, "copy", source, &why);
            filling.still.push(source.to_path_buf());
        }
        return;
    }
    let children = match std::fs::read_dir(source) {
        Ok(children) => children,
        Err(err) => {
            filling.still.push(source.to_path_buf());
            return fail(done, "copy", source, &err);
        }
    };
    // A copy of a read-only folder is read-only too: writable while it is filled, then as it was.
    let shut = std::fs::symlink_metadata(target)
        .ok()
        .map(|held| held.permissions())
        .filter(|held| held.mode() & 0o200 == 0);
    if let Some(shut) = &shut {
        let open = std::fs::Permissions::from_mode(shut.mode() | 0o700);
        let _ = std::fs::set_permissions(target, open);
    }
    for child in children {
        if tracker.check().is_err() {
            break;
        }
        match child {
            Ok(child) => fill(
                &child.path(),
                &target.join(child.file_name()),
                tracker,
                done,
                filling,
            ),
            Err(err) => {
                filling.still.push(source.to_path_buf());
                fail(done, "copy", source, &err);
            }
        }
    }
    if let Some(shut) = shut {
        let _ = std::fs::set_permissions(target, shut);
    }
}

/// How a copy or move deals with names that are taken, and where the old files go.
struct Plan<'a> {
    clash: Clash,
    /// Sources with an answer of their own.
    choices: &'a [(PathBuf, Clash)],
    /// The home Trash: a replaced file goes there.
    home: &'a Path,
}

impl Plan<'_> {
    /// What was said about the name of `source`.
    fn answer(&self, source: &Path) -> Clash {
        self.choices
            .iter()
            .find_map(|(asked, clash)| (asked == source).then_some(*clash))
            .unwrap_or(self.clash)
    }
}

/// Whether `path` is a folder itself, not a link to one.
fn is_folder(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|metadata| metadata.is_dir())
}

/// Puts what is in the folder `from` into the folder `to`, which has the name already: a folder in both is merged
/// in turn, a file in both is replaced (the old one to the Trash, so Undo brings it back). A move takes the
/// original folder away once it is empty; if something stayed (an error, a cancel) it stays too.
fn merge(
    from: &Path,
    to: &Path,
    moving: bool,
    plan: &Plan,
    tracker: &mut Tracker,
    done: &mut Done,
) {
    let verb = if moving { "move" } else { "copy" };
    let children = match std::fs::read_dir(from) {
        Ok(entries) => entries
            .filter_map(|entry| match entry {
                Ok(entry) => Some(entry.path()),
                Err(err) => {
                    fail(done, verb, from, &err);
                    None
                }
            })
            .collect::<Vec<_>>(),
        Err(err) => {
            fail(done, verb, from, &err);
            let into = to.parent().unwrap_or(to);
            missed(done, moving, from, into, How::Place(Clash::Merge));
            return;
        }
    };
    let inner = Plan {
        clash: Clash::Merge,
        choices: &[],
        home: plan.home,
    };
    let (errors, skipped) = (done.errors.len(), tracker.skipped.len());
    // What is made inside is not a result of its own: the folder is.
    transfer(
        &children,
        to,
        moving,
        &inner,
        tracker,
        done,
        &mut Vec::new(),
    );
    let whole =
        done.errors.len() == errors && tracker.skipped.len() == skipped && !tracker.cancelled;
    if moving && whole {
        // Only an empty folder goes (`remove_dir`); the permissions and times of the old one go with it.
        let _ = std::fs::remove_dir(from);
    } else if moving {
        left(done, moving).folders.push(from.to_path_buf());
    }
}

/// Local time as the Trash spec wants it.
fn stamp() -> String {
    gtk::glib::DateTime::now_local()
        .ok()
        .and_then(|now| now.format("%Y-%m-%dT%H:%M:%S").ok())
        .map(String::from)
        .unwrap_or_default()
}

/// Copies or moves each of `paths` into `into`, as the clash policy says. A failure on one is
/// reported and the rest goes on; a cancel stops the lot.
fn transfer(
    paths: &[PathBuf],
    into: &Path,
    moving: bool,
    plan: &Plan,
    tracker: &mut Tracker,
    done: &mut Done,
    results: &mut Vec<PathBuf>,
) {
    let verb = if moving { "move" } else { "copy" };
    for path in paths {
        if tracker.check().is_err() {
            break;
        }
        let Some(file_name) = path.file_name() else {
            fail(done, verb, path, &"it has no name");
            continue;
        };
        if moving && path.parent() == Some(into) {
            results.push(path.clone());
            continue;
        }
        if files::is_within(into, path) {
            fail(done, verb, path, &"a folder can't go inside itself");
            continue;
        }
        let mut target = into.join(file_name);
        // The same file under another path (a folder reached through a link): merging or replacing it would take
        // away what is being read, so a move refuses, and a copy makes a second one.
        let itself = same_file(path, &target);
        if moving && itself {
            fail(done, verb, path, &"it is already there");
            continue;
        }
        // When replacing: the name the new one gets once it is whole. Until then it is made under a hidden name
        // and the old one stays where it is, so a crash or a closed app half way leaves the old one untouched.
        let mut replacing = None;
        if target.symlink_metadata().is_ok() {
            // Copying a file onto itself can only mean a second copy.
            let policy = if itself {
                Clash::KeepBoth
            } else {
                plan.answer(path)
            };
            if policy == Clash::Merge && is_folder(path) && is_folder(&target) {
                merge(path, &target, moving, plan, tracker, done);
                results.push(target);
                continue;
            }
            match policy {
                Clash::KeepBoth => target = files::free_name_os(into, file_name),
                Clash::Skip => {
                    done.clashed.push(path.clone());
                    continue;
                }
                // A merge that isn't of two folders is a replace.
                Clash::Replace | Clash::Merge => {
                    if files::is_within(path, &target) {
                        fail(done, verb, path, &"it is inside what it would replace");
                        continue;
                    }
                    replacing = Some(std::mem::replace(
                        &mut target,
                        hidden(into, file_name, "new"),
                    ));
                }
            }
        }
        let (skipped, errors) = (tracker.skipped.len(), tracker.errors.len());
        let records = done.undo.len();
        let mut result = if moving {
            files::move_item(path, &target, tracker)
        } else {
            files::copy_item(path, &target, tracker)
        };
        let whole = tracker.skipped.len() == skipped && tracker.errors.len() == errors;
        // A move across disks whose original couldn't be removed afterwards: the copy is all there.
        let complete = result.is_ok() || std::mem::take(&mut tracker.leftover);
        // Part of the original went and part did not: no one step takes that back without losing some of it.
        let split = std::mem::take(&mut tracker.split);
        let failed: Vec<PathBuf> = tracker.errors[errors..]
            .iter()
            .map(|(inner, _)| inner.clone())
            .collect();
        let replaced = replacing.is_some();
        for (inner, err) in tracker.errors.drain(errors..) {
            fail(done, verb, &inner, &err);
        }
        // Only a copy or move that got there made what is at `target`; anything else there is someone else's.
        // A lone special file is skipped, and makes nothing.
        let lone = tracker.skipped[skipped..].contains(path);
        let mut made = complete && !lone && target.symlink_metadata().is_ok();
        // How Undo takes the new one away, when not as usual.
        let mut back = None;
        // The hidden name the new one had, for what was said about it under that name.
        let mut temporary = None;
        if let Some(real) = replacing {
            // The new one is whole under its hidden name. Only now the old one steps aside, the new one takes
            // its name, and the old one goes to the Trash. A new one that isn't all there (a lone FIFO makes
            // nothing, and a tree that lost files is no replacement) is taken away, and the old one never moved.
            if made && whole {
                match swap(&target, &real, || hidden(into, file_name, "replaced")) {
                    Swap::Not(err) => {
                        if split {
                            half_moved(done, verb, path, &target);
                            continue;
                        }
                        take_back(&target, path, moving && result.is_ok(), done);
                        made = false;
                        result = Err(err);
                    }
                    Swap::Stuck { old, new } => {
                        stuck(done, verb, path, &old, &new);
                        continue;
                    }
                    Swap::Done(held) => {
                        temporary = Some(std::mem::replace(&mut target, real));
                        // It goes to the Trash under its own name, and ahead of the new one in the undo records,
                        // so that Undo takes the new one away first and then puts the old one back.
                        match files::trash_item_as(&held, &target, &stamp(), plan.home) {
                            Ok(item) => done.undo.push(Undo::Trashed(item)),
                            // No Trash for it. It is never deleted: it stays, beside the new one.
                            Err(_) => match keep_beside(&held, into, file_name) {
                                Ok(kept) => {
                                    done.notes.push(format!(
                                        "Replaced “{}”; the old one is kept as “{}”",
                                        name(&target),
                                        name(&kept)
                                    ));
                                    done.undo.push(Undo::Moved {
                                        from: target.clone(),
                                        to: kept,
                                    });
                                    // A new one that has no source to go back to has no Trash to go to either:
                                    // Undo moves it aside.
                                    if !moving || result.is_err() {
                                        back = Some(Undo::Moved {
                                            from: files::free_name_os(into, file_name),
                                            to: target.clone(),
                                        });
                                    }
                                }
                                // Not even that: swap them back, and both are as they were.
                                Err(err) => {
                                    match swap(&held, &target, || hidden(into, file_name, "new")) {
                                        Swap::Done(new) if split => {
                                            half_moved(done, verb, path, &new);
                                            continue;
                                        }
                                        Swap::Done(new) => {
                                            take_back(&new, path, moving && result.is_ok(), done);
                                        }
                                        Swap::Not(_) => {
                                            stuck(done, verb, path, &held, &target);
                                            continue;
                                        }
                                        Swap::Stuck { old, new } => {
                                            stuck(done, verb, path, &new, &old);
                                            continue;
                                        }
                                    }
                                    made = false;
                                    result = Err(err);
                                }
                            },
                        }
                    }
                }
            } else {
                if made {
                    let _ = files::remove_tree(&target);
                }
                made = false;
                if result.is_ok() {
                    result = Err(std::io::Error::other(if complete {
                        "not everything could be copied, so the old one stays"
                    } else {
                        "it can't be copied, so the old one stays"
                    }));
                }
            }
        }
        let new = back.unwrap_or_else(|| {
            if moving && result.is_ok() {
                Undo::Moved {
                    from: path.clone(),
                    to: target.clone(),
                }
            } else {
                Undo::Created {
                    path: target.clone(),
                }
            }
        });
        match result {
            // A lone special file is skipped: nothing was made, so there is nothing to report.
            Ok(()) if !made => {}
            Ok(()) => {
                done.undo.push(new);
                // A copy of a folder that lost some of what is in it: a second try puts that in.
                if !failed.is_empty() && !moving && !replaced {
                    let how = How::Fill {
                        target: target.clone(),
                        failed,
                    };
                    missed(done, moving, path, into, how);
                }
                results.push(target);
            }
            Err(_) if tracker.cancelled => break,
            Err(ref err) => {
                let mut said = err.to_string();
                if let Some(temporary) = temporary {
                    said = said.replace(
                        &temporary.display().to_string(),
                        &target.display().to_string(),
                    );
                }
                fail(done, verb, path, &said);
                // With the copy all there and only the original left, there is nothing to try again, and Undo
                // takes the new one away.
                if made {
                    done.undo.push(new);
                } else {
                    missed(done, moving, path, into, How::Place(plan.answer(path)));
                }
            }
        }
        // Not even the record of a replaced file: it is in the Trash, or beside the new one, and stays there.
        if split {
            done.undo.truncate(records);
        }
    }
}

/// Whether two paths are one file or folder (a link is itself, not what it points to).
fn same_file(one: &Path, other: &Path) -> bool {
    let number = |path: &Path| {
        path.symlink_metadata()
            .map(|held| (held.dev(), held.ino()))
            .ok()
    };
    number(one).is_some_and(|held| number(other) == Some(held))
}

/// A hidden name beside `name` that no other job uses: this run's, by its process and a count.
fn hidden(into: &Path, name: &OsStr, what: &str) -> PathBuf {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let end = format!(".{}-{count}.autark-{what}", std::process::id());
    // Short enough for a file name, with room for the “.autark-part” of a copy under way.
    let room = 255 - ".".len() - end.len() - ".autark-part".len();
    let mut kept = name.as_bytes();
    if kept.len() > room {
        let mut cut = room;
        while cut > 0 && kept[cut] & 0xC0 == 0x80 {
            cut -= 1;
        }
        kept = &kept[..cut];
    }
    let mut hidden = OsString::from(".");
    hidden.push(OsStr::from_bytes(kept));
    hidden.push(end);
    files::free_name_os(into, &hidden)
}

/// How putting the new one in the old one's place went.
enum Swap {
    /// It is there; the old one is now at this hidden name.
    Done(PathBuf),
    /// Nothing changed.
    Not(std::io::Error),
    /// Half way, and it would not go back: the old one is at `old`, the new one at `new`.
    Stuck { old: PathBuf, new: PathBuf },
}

/// Puts what is at `new` where `real` is: in one step where the disk can exchange two names, else by way of a
/// `spare` one. No name that is taken is ever written over.
fn swap(new: &Path, real: &Path, spare: impl FnOnce() -> PathBuf) -> Swap {
    #[cfg(not(test))]
    let exchanged = files::exchange(new, real);
    #[cfg(test)]
    let exchanged = match BETWEEN.get() {
        Some(_) => Err(std::io::ErrorKind::Unsupported.into()),
        None => files::exchange(new, real),
    };
    match exchanged {
        Ok(()) => return Swap::Done(new.to_path_buf()),
        Err(err) if err.kind() != std::io::ErrorKind::Unsupported => return Swap::Not(err),
        Err(_) => {}
    }
    let held = spare();
    if let Err(err) = files::rename_noreplace(real, &held) {
        return Swap::Not(err);
    }
    #[cfg(test)]
    if let Some(between) = BETWEEN.get() {
        between(real);
    }
    match files::rename_noreplace(new, real) {
        Ok(()) => Swap::Done(held),
        Err(err) => match files::rename_noreplace(&held, real) {
            Ok(()) => Swap::Not(err),
            Err(_) => Swap::Stuck {
                old: held,
                new: new.to_path_buf(),
            },
        },
    }
}

/// A replace that stopped half way: both files are left as they are, and said where. Nothing is offered that would
/// move either again.
fn stuck(done: &mut Done, verb: &str, path: &Path, old: &Path, new: &Path) {
    let said = format!(
        "it could not be swapped in, nor the old one put back. The old one is now at {}, and the new one at {}",
        old.display(),
        new.display()
    );
    fail(done, verb, path, &said);
}

/// Gives a replaced file that no Trash takes a name of its own beside the new one.
fn keep_beside(held: &Path, into: &Path, name: &OsStr) -> std::io::Result<PathBuf> {
    #[cfg(test)]
    if let Some(first) = KEEP_FAILS.get() {
        first(into);
        return Err(std::io::Error::other(
            "there is no Trash for the old one, and it can't be kept beside",
        ));
    }
    loop {
        let kept = files::free_name_os(into, name);
        match files::rename_noreplace(held, &kept) {
            // Taken in that instant: the next free one.
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            renamed => return renamed.map(|()| kept),
        }
    }
}

/// A replacement that is not to be, of an original that is half gone: the new one is the one place where all of it is,
/// so it stays, and is named.
fn half_moved(done: &mut Done, verb: &str, path: &Path, new: &Path) {
    let said = format!(
        "part of it was moved; everything copied is at {}",
        new.display()
    );
    fail(done, verb, path, &said);
}

/// Undoes the making of `new`, a replacement that is not to be: a copy is removed, and what was moved goes back to
/// `source`, across disks too. `moving` only where the original is gone; one that stayed keeps the only say.
fn take_back(new: &Path, source: &Path, moving: bool, done: &mut Done) {
    let taken = if moving {
        files::move_item(new, source, &mut Tracker::new(None, None))
    } else {
        files::remove_tree(new)
    };
    if let Err(err) = taken {
        fail(done, "take back", new, &err);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    #[test]
    fn archives_are_known_by_name() {
        for yes in [
            "a.zip",
            "A.ZIP",
            "backup.tar.gz",
            "x.tgz",
            "y.7z",
            "z.tar.zst",
        ] {
            assert!(is_archive(Path::new(yes)), "{yes}");
        }
        for no in ["notes.txt", "zip", ".zip", "tar.gz", "photo.png"] {
            assert!(!is_archive(Path::new(no)), "{no}");
        }
    }

    /// Points the runs on this thread at the `autark-archive` built with these tests (`cargo test -p autark-archive
    /// -p autark-files` builds it); false, with a note, when it isn't built.
    fn use_built_archive_tool() -> bool {
        let tool = std::env::current_exe()
            .ok()
            .and_then(|exe| Some(exe.parent()?.parent()?.join("autark-archive")));
        match tool.filter(|tool| tool.exists()) {
            Some(tool) => {
                ARCHIVE_TOOL.with(|slot| *slot.borrow_mut() = Some(tool));
                true
            }
            None => {
                eprintln!("autark-archive isn't built: test with -p autark-archive too");
                false
            }
        }
    }

    /// Bytes that don't pack small, without a random crate.
    fn noise(len: usize) -> Vec<u8> {
        let mut state = 0x9e37_79b9_u32;
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as u8
            })
            .collect()
    }

    #[test]
    fn cancelling_a_compress_stops_the_tool_and_leaves_no_archive() {
        if !use_built_archive_tool() {
            return;
        }
        let dir = scratch("archive-cancel");
        std::fs::create_dir(dir.join("big")).unwrap();
        std::fs::write(dir.join("big/noise.bin"), noise(40_000_000)).unwrap();
        let flag = AtomicBool::new(false);
        let mut total = 0;
        let mut raise = |progress: &Progress| {
            total = progress.total_bytes;
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
        };
        let started = std::time::Instant::now();
        let done = run_with(
            Op::Compress(vec![dir.join("big")], false),
            Options {
                cancel: Some(&flag),
                progress: Some(&mut raise),
                ..Options::default()
            },
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        assert!(done.cancelled);
        assert_eq!(done.message, "Cancelled");
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        assert!(done.results.is_empty() && done.undo.is_empty());
        assert!(!dir.join("big.zip").exists());
        assert_eq!(total, 40_000_000, "the strip is told the bytes");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn odd_names_and_a_damaged_part_go_through_the_archive_tool() {
        use std::os::unix::ffi::OsStrExt;
        if !use_built_archive_tool() {
            return;
        }
        let dir = scratch("archive-odd");
        let odd = dir.join(OsStr::from_bytes(b"@bad\xff.bin"));
        std::fs::write(&odd, noise(20_000)).unwrap();
        std::fs::write(dir.join("-fine.txt"), "fine").unwrap();
        let packed = run(Op::Compress(
            vec![odd.clone(), dir.join("-fine.txt")],
            false,
        ));
        assert!(packed.errors.is_empty(), "{:?}", packed.errors);
        assert_eq!(packed.results, vec![dir.join("Archive.zip")]);
        let unpacked = run(Op::Extract(packed.results.clone()));
        assert!(unpacked.errors.is_empty(), "{:?}", unpacked.errors);
        assert_eq!(
            std::fs::read(dir.join("Archive").join(odd.file_name().unwrap())).unwrap(),
            noise(20_000)
        );

        // A damaged part: the rest still comes out, and the part is named.
        let mut bytes = std::fs::read(dir.join("Archive.zip")).unwrap();
        for byte in &mut bytes[2_000..2_010] {
            *byte ^= 0xff;
        }
        std::fs::write(dir.join("Archive.zip"), bytes).unwrap();
        let damaged = run(Op::Extract(packed.results.clone()));
        assert_eq!(damaged.results, vec![dir.join("Archive 2")]);
        assert_eq!(
            std::fs::read(dir.join("Archive 2/-fine.txt")).unwrap(),
            b"fine"
        );
        assert_eq!(damaged.errors.len(), 1, "{:?}", damaged.errors);
        assert!(damaged.errors[0].contains("@bad"), "{:?}", damaged.errors);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn packing_and_unpacking_go_through_the_archive_tool() {
        if !use_built_archive_tool() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("autark-ops-archive-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("folder")).unwrap();
        std::fs::write(dir.join("folder/a.txt"), "a").unwrap();
        std::fs::write(dir.join("b.txt"), "b").unwrap();
        let packed = run(Op::Compress(
            vec![dir.join("folder"), dir.join("b.txt")],
            false,
        ));
        assert!(packed.errors.is_empty(), "{:?}", packed.errors);
        assert_eq!(packed.results, vec![dir.join("Archive.zip")]);
        let unpacked = run(Op::Extract(packed.results.clone()));
        assert!(unpacked.errors.is_empty(), "{:?}", unpacked.errors);
        assert_eq!(unpacked.results, vec![dir.join("Archive")]);
        assert!(dir.join("Archive/folder/a.txt").exists() && dir.join("Archive/b.txt").exists());
        let bad = run(Op::Extract(vec![dir.join("b.txt")]));
        assert_eq!(bad.errors.len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn copies_beside_and_refuses_into_itself() {
        let dir = std::env::temp_dir().join(format!("autark-ops-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("folder")).unwrap();
        std::fs::write(dir.join("plan.md"), "plan").unwrap();
        let done = run(Op::Copy(vec![dir.join("plan.md")], dir.clone()));
        assert_eq!(done.results, vec![dir.join("plan 2.md")]);
        assert_eq!(done.message, "Copied “plan 2.md”");
        let done = run(Op::Move(vec![dir.join("folder")], dir.join("folder")));
        assert!(done.results.is_empty());
        assert_eq!(done.errors.len(), 1);
        let done = run(Op::Move(
            vec![dir.join("plan.md"), dir.join("plan 2.md")],
            dir.join("folder"),
        ));
        assert_eq!(done.message, "Moved 2 items");
        assert!(dir.join("folder/plan 2.md").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("autark-ops-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn mkfifo(path: &Path) {
        let status = std::process::Command::new("mkfifo")
            .arg(path)
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn each_clash_policy() {
        let dir = scratch("clash");
        std::fs::create_dir_all(dir.join("into")).unwrap();
        std::fs::write(dir.join("a.txt"), "new").unwrap();
        std::fs::write(dir.join("into/a.txt"), "old").unwrap();
        let read = |path: &str| std::fs::read_to_string(dir.join(path)).unwrap();
        let trash = dir.join("Trash");
        let copy = |clash| {
            run_with(
                Op::Copy(vec![dir.join("a.txt")], dir.join("into")),
                Options {
                    clash,
                    home_trash: Some(&trash),
                    choices: &[],
                    ..Options::default()
                },
            )
        };

        let kept = copy(Clash::KeepBoth);
        assert_eq!(kept.results, vec![dir.join("into/a 2.txt")]);
        assert_eq!(
            (read("into/a.txt").as_str(), read("into/a 2.txt").as_str()),
            ("old", "new")
        );

        let skipped = copy(Clash::Skip);
        assert!(skipped.results.is_empty() && skipped.errors.is_empty());
        assert_eq!(skipped.clashed, vec![dir.join("a.txt")]);
        assert_eq!(read("into/a.txt"), "old");
        assert!(!dir.join("into/a 3.txt").exists());

        let replaced = copy(Clash::Replace);
        assert_eq!(replaced.results, vec![dir.join("into/a.txt")]);
        assert_eq!(read("into/a.txt"), "new");
        let names = std::fs::read_dir(dir.join("into")).unwrap().count();
        assert_eq!(names, 2, "nothing is left of the old one");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// F39: two folders of one name become one, instead of the old one being swapped for the new.
    fn two_folders(name: &str) -> PathBuf {
        let dir = scratch(name);
        for folder in ["src/d/sub", "into/d/sub"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        for (file, text) in [
            ("src/d/a", "new a"),
            ("src/d/sub/x", "new x"),
            ("into/d/a", "old a"),
            ("into/d/b", "old b"),
            ("into/d/sub/y", "old y"),
        ] {
            std::fs::write(dir.join(file), text).unwrap();
        }
        dir
    }

    fn text(dir: &Path, file: &str) -> Option<String> {
        std::fs::read_to_string(dir.join(file)).ok()
    }

    #[test]
    fn a_copy_that_merges_keeps_what_the_folder_already_held() {
        let dir = two_folders("merge-copy");
        let trash = dir.join("Trash");
        let done = run_with(
            Op::Copy(vec![dir.join("src/d")], dir.join("into")),
            Options {
                clash: Clash::Merge,
                home_trash: Some(&trash),
                ..Options::default()
            },
        );
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        assert_eq!(done.results, vec![dir.join("into/d")]);
        let held = |file| text(&dir, file);
        assert_eq!(
            held("into/d/a").as_deref(),
            Some("new a"),
            "a clash is replaced"
        );
        assert_eq!(
            held("into/d/b").as_deref(),
            Some("old b"),
            "the rest is kept"
        );
        assert_eq!(held("into/d/sub/y").as_deref(), Some("old y"));
        assert_eq!(
            held("into/d/sub/x").as_deref(),
            Some("new x"),
            "a folder in both is merged too"
        );
        assert_eq!(
            held("src/d/a").as_deref(),
            Some("new a"),
            "a copy leaves the original"
        );
        let names = std::fs::read_dir(dir.join("into/d")).unwrap().count();
        assert_eq!(names, 3, "no hidden leftovers: {names}");
        // The replaced file is in the Trash, and Undo can bring it back.
        assert!(
            done.undo.iter().any(
                |undo| matches!(undo, Undo::Trashed(item) if item.original == dir.join("into/d/a"))
            ),
            "{:?}",
            done.undo
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_move_that_merges_empties_the_original_folder() {
        let dir = two_folders("merge-move");
        let trash = dir.join("Trash");
        let done = run_with(
            Op::Move(vec![dir.join("src/d")], dir.join("into")),
            Options {
                clash: Clash::Merge,
                home_trash: Some(&trash),
                ..Options::default()
            },
        );
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        assert_eq!(done.results, vec![dir.join("into/d")]);
        assert!(!dir.join("src/d").exists(), "nothing is left to move");
        assert_eq!(text(&dir, "into/d/sub/x").as_deref(), Some("new x"));
        assert_eq!(text(&dir, "into/d/sub/y").as_deref(), Some("old y"));
        assert_eq!(text(&dir, "into/d/a").as_deref(), Some("new a"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_merge_that_leaves_something_behind_keeps_the_original_folder() {
        let dir = two_folders("merge-stuck");
        // A file that can't be moved: its folder is read only, so the move fails and the file stays.
        std::fs::set_permissions(
            dir.join("src/d/sub"),
            std::fs::Permissions::from_mode(0o555),
        )
        .unwrap();
        let done = run_with(
            Op::Move(vec![dir.join("src/d")], dir.join("into")),
            Options {
                clash: Clash::Merge,
                home_trash: Some(&dir.join("Trash")),
                ..Options::default()
            },
        );
        std::fs::set_permissions(
            dir.join("src/d/sub"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        // Running as root nothing is refused: then there is nothing to see.
        if !done.errors.is_empty() {
            assert!(dir.join("src/d/sub/x").exists(), "what couldn't go stays");
            assert!(dir.join("src/d").exists());
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_merge_of_a_folder_and_a_file_is_a_replace() {
        let dir = scratch("merge-kinds");
        std::fs::create_dir_all(dir.join("src/n")).unwrap();
        std::fs::create_dir_all(dir.join("into")).unwrap();
        std::fs::write(dir.join("src/n/inside"), "in").unwrap();
        std::fs::write(dir.join("into/n"), "a file").unwrap();
        let done = run_with(
            Op::Copy(vec![dir.join("src/n")], dir.join("into")),
            Options {
                clash: Clash::Merge,
                home_trash: Some(&dir.join("Trash")),
                ..Options::default()
            },
        );
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        assert_eq!(text(&dir, "into/n/inside").as_deref(), Some("in"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn each_clash_can_have_its_own_answer() {
        let dir = scratch("choices");
        std::fs::create_dir_all(dir.join("into")).unwrap();
        for name in ["a", "b", "c"] {
            std::fs::write(dir.join(name), format!("new {name}")).unwrap();
            std::fs::write(dir.join("into").join(name), format!("old {name}")).unwrap();
        }
        let sources: Vec<_> = ["a", "b", "c"].iter().map(|name| dir.join(name)).collect();
        let choices = [
            (dir.join("a"), Clash::Skip),
            (dir.join("b"), Clash::Replace),
        ];
        let done = run_with(
            Op::Copy(sources, dir.join("into")),
            Options {
                choices: &choices,
                home_trash: Some(&dir.join("Trash")),
                ..Options::default()
            },
        );
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        assert_eq!(text(&dir, "into/a").as_deref(), Some("old a"), "skipped");
        assert_eq!(text(&dir, "into/b").as_deref(), Some("new b"), "replaced");
        assert_eq!(
            text(&dir, "into/c").as_deref(),
            Some("old c"),
            "the default keeps both…"
        );
        assert_eq!(
            text(&dir, "into/c 2").as_deref(),
            Some("new c"),
            "…side by side"
        );
        assert_eq!(done.clashed, vec![dir.join("a")]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_replace_that_fails_puts_the_old_one_back() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("replace-fails");
        std::fs::create_dir(dir.join("into")).unwrap();
        std::fs::write(dir.join("into/a"), "old").unwrap();
        std::fs::write(dir.join("a"), "new").unwrap();
        std::fs::set_permissions(dir.join("a"), std::fs::Permissions::from_mode(0o000)).unwrap();
        let done = run_with(
            Op::Copy(vec![dir.join("a")], dir.join("into")),
            Options {
                clash: Clash::Replace,
                ..Options::default()
            },
        );
        // Root reads it anyway, and then there is nothing to put back.
        if done.errors.is_empty() {
            std::fs::remove_dir_all(&dir).unwrap();
            return;
        }
        assert_eq!(std::fs::read(dir.join("into/a")).unwrap(), b"old");
        assert_eq!(std::fs::read_dir(dir.join("into")).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A replace on a disk whose Trash cannot be made: its place is taken by a file.
    fn replace_with_no_trash(dir: &Path, moving: bool) -> Done {
        std::fs::create_dir_all(dir.join("into")).unwrap();
        std::fs::write(dir.join("into/a"), "old").unwrap();
        std::fs::write(dir.join("a"), "new").unwrap();
        std::fs::write(dir.join("trash"), "in the way").unwrap();
        let op = if moving { Op::Move } else { Op::Copy };
        run_with(
            op(vec![dir.join("a")], dir.join("into")),
            Options {
                clash: Clash::Replace,
                home_trash: Some(&dir.join("trash")),
                ..Options::default()
            },
        )
    }

    #[test]
    fn a_replace_whose_old_file_cannot_be_trashed_keeps_it_beside_and_says_so() {
        for moving in [false, true] {
            let dir = scratch("replace-no-trash");
            let done = replace_with_no_trash(&dir, moving);
            assert_eq!(text(&dir, "into/a").as_deref(), Some("new"));
            assert_eq!(
                text(&dir, "into/a 2").as_deref(),
                Some("old"),
                "never deleted"
            );
            assert_eq!(std::fs::read_dir(dir.join("into")).unwrap().count(), 2);
            assert!(done.errors.is_empty(), "{:?}", done.errors);
            assert_eq!(done.results, vec![dir.join("into/a")]);
            assert_eq!(done.notes, ["Replaced “a”; the old one is kept as “a 2”"]);
            assert!(!done.undo.is_empty(), "Undo is offered");
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn a_refused_replace_moves_the_file_back_across_disks() {
        let dir = scratch("replace-no-keep-far");
        std::fs::create_dir_all(dir.join("into")).unwrap();
        std::fs::write(dir.join("into/a"), "old").unwrap();
        std::fs::write(dir.join("trash"), "in the way").unwrap();
        let far = Path::new("/dev/shm").join(format!("autark-ops-back-{}", std::process::id()));
        std::fs::create_dir_all(&far).unwrap();
        std::fs::write(far.join("a"), "new").unwrap();
        KEEP_FAILS.set(Some(|_| {}));
        let done = run_with(
            Op::Move(vec![far.join("a")], dir.join("into")),
            Options {
                clash: Clash::Replace,
                home_trash: Some(&dir.join("trash")),
                ..Options::default()
            },
        );
        KEEP_FAILS.set(None);
        assert_eq!(text(&dir, "into/a").as_deref(), Some("old"));
        assert_eq!(text(&far, "a").as_deref(), Some("new"), "{:?}", done.errors);
        assert_eq!(std::fs::read_dir(dir.join("into")).unwrap().count(), 1);
        std::fs::remove_dir_all(&far).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_replace_that_can_neither_trash_nor_keep_the_old_file_does_not_happen() {
        for moving in [false, true] {
            let dir = scratch("replace-no-keep");
            KEEP_FAILS.set(Some(|_| {}));
            let done = replace_with_no_trash(&dir, moving);
            KEEP_FAILS.set(None);
            assert_eq!(text(&dir, "into/a").as_deref(), Some("old"));
            assert_eq!(text(&dir, "a").as_deref(), Some("new"));
            assert_eq!(std::fs::read_dir(dir.join("into")).unwrap().count(), 1);
            assert!(done.results.is_empty() && done.undo.is_empty());
            assert!(!done.errors.is_empty());
            assert_eq!(sources(&done), [dir.join("a")]);
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn replacing_with_a_fifo_keeps_the_old_file() {
        let dir = scratch("replace-fifo");
        std::fs::create_dir(dir.join("into")).unwrap();
        std::fs::write(dir.join("into/p"), "old").unwrap();
        mkfifo(&dir.join("p"));
        let done = run_with(
            Op::Copy(vec![dir.join("p")], dir.join("into")),
            Options {
                clash: Clash::Replace,
                ..Options::default()
            },
        );
        assert_eq!(std::fs::read(dir.join("into/p")).unwrap(), b"old");
        assert!(done.results.is_empty() && done.undo.is_empty());
        assert_eq!(done.skipped, vec![dir.join("p")]);
        assert!(!done.errors.is_empty(), "the failed replace is reported");
        assert_eq!(
            std::fs::read_dir(dir.join("into")).unwrap().count(),
            1,
            "no held copy is left"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn replacing_with_a_tree_that_holds_a_fifo_keeps_the_old_folder() {
        let dir = scratch("replace-tree");
        std::fs::create_dir_all(dir.join("into/d")).unwrap();
        std::fs::write(dir.join("into/d/old"), "old").unwrap();
        std::fs::create_dir_all(dir.join("d")).unwrap();
        std::fs::write(dir.join("d/new"), "new").unwrap();
        mkfifo(&dir.join("d/pipe"));
        let done = run_with(
            Op::Copy(vec![dir.join("d")], dir.join("into")),
            Options {
                clash: Clash::Replace,
                ..Options::default()
            },
        );
        assert_eq!(std::fs::read(dir.join("into/d/old")).unwrap(), b"old");
        assert!(!dir.join("into/d/new").exists(), "the half copy is gone");
        assert!(done.results.is_empty() && done.undo.is_empty());
        assert!(!done.errors.is_empty());
        assert_eq!(std::fs::read_dir(dir.join("into")).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// F38: a copy that can't fit is refused before anything is written.
    #[test]
    fn a_copy_that_cannot_fit_is_refused_before_it_starts() {
        let dir = scratch("room");
        std::fs::write(dir.join("a.txt"), "x").unwrap();
        assert!(room(&[dir.join("a.txt")], &dir, 1).is_ok());
        let why = room(&[dir.join("a.txt")], &dir, u64::MAX).unwrap_err();
        assert!(why.starts_with("There isn't room for it there"), "{why}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_replace_keeps_the_old_file_until_the_new_one_is_whole() {
        // While the new one is written, the old one is still there under its own name: a crash or a closed app
        // half way leaves it as it was. The new one is under a hidden name that says what it is.
        let dir = scratch("held");
        std::fs::create_dir(dir.join("into")).unwrap();
        std::fs::write(dir.join("into/a.txt"), "old").unwrap();
        std::fs::write(dir.join("a.txt"), "new").unwrap();
        let flag = AtomicBool::new(false);
        let trash = dir.join("Trash");
        let mut seen = Vec::new();
        let mut watch = |_: &Progress| {
            let names: Vec<_> = std::fs::read_dir(dir.join("into"))
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            let old = std::fs::read(dir.join("into/a.txt")).ok();
            seen.push((names, old));
        };
        let done = run_with(
            Op::Copy(vec![dir.join("a.txt")], dir.join("into")),
            Options {
                clash: Clash::Replace,
                cancel: Some(&flag),
                progress: Some(&mut watch),
                home_trash: Some(&trash),
                choices: &[],
            },
        );
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        // The reports from while the new one is written (the last report comes after the swap).
        let writing: Vec<_> = seen
            .iter()
            .filter(|(names, _)| {
                names.iter().map(|name| name.to_string_lossy()).any(|name| {
                    name.starts_with(".a.txt.") && name.ends_with(".autark-new.autark-part")
                })
            })
            .collect();
        assert!(!writing.is_empty(), "{seen:?}");
        for (names, old) in writing {
            assert_eq!(old.as_deref(), Some(&b"old"[..]), "{names:?}");
        }
        assert_eq!(std::fs::read(dir.join("into/a.txt")).unwrap(), b"new");
        assert_eq!(std::fs::read_dir(dir.join("into")).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_folder_replaces_a_folder_whole() {
        let dir = scratch("replace-dir");
        std::fs::create_dir_all(dir.join("into/d")).unwrap();
        std::fs::write(dir.join("into/d/old"), "old").unwrap();
        std::fs::create_dir_all(dir.join("d")).unwrap();
        std::fs::write(dir.join("d/new"), "new").unwrap();
        let trash = dir.join("Trash");
        let done = run_with(
            Op::Move(vec![dir.join("d")], dir.join("into")),
            Options {
                clash: Clash::Replace,
                home_trash: Some(&trash),
                choices: &[],
                ..Options::default()
            },
        );
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        assert!(dir.join("into/d/new").exists() && !dir.join("into/d/old").exists());
        // The old folder is in the Trash under its own name, and Undo has it.
        assert_eq!(std::fs::read(trash.join("files/d/old")).unwrap(), b"old");
        assert!(
            matches!(done.undo.as_slice(), [Undo::Trashed(item), Undo::Moved { .. }] if item.original == dir.join("into/d"))
        );
        assert!(!dir.join("d").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_fifo_in_a_tree_is_reported_and_the_rest_copies() {
        let dir = scratch("fifo");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a"), "a").unwrap();
        mkfifo(&dir.join("src/pipe"));
        std::fs::create_dir(dir.join("into")).unwrap();
        let started = std::time::Instant::now();
        let done = run(Op::Copy(vec![dir.join("src")], dir.join("into")));
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        assert_eq!(done.skipped, vec![dir.join("src/pipe")]);
        assert_eq!(std::fs::read(dir.join("into/src/a")).unwrap(), b"a");
        assert!(!dir.join("into/src/pipe").exists());
        assert!(done.message.contains("left out"), "{}", done.message);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_fifo_alone_leaves_no_empty_copy() {
        let dir = scratch("fifo-alone");
        mkfifo(&dir.join("pipe"));
        let done = run(Op::Copy(vec![dir.join("pipe")], dir.clone()));
        assert!(done.results.is_empty());
        assert_eq!(done.skipped, vec![dir.join("pipe")]);
        assert!(!dir.join("pipe 2").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cancel_stops_the_run_and_leaves_no_partial_copy() {
        let dir = scratch("cancel");
        std::fs::create_dir_all(dir.join("big")).unwrap();
        std::fs::write(dir.join("big/a"), vec![1u8; 700 * 1024]).unwrap();
        std::fs::write(dir.join("other"), "x").unwrap();
        std::fs::create_dir(dir.join("into")).unwrap();
        let flag = AtomicBool::new(false);
        let mut raise = |progress: &Progress| {
            if progress.bytes > 0 {
                flag.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        };
        let done = run_with(
            Op::Copy(vec![dir.join("big"), dir.join("other")], dir.join("into")),
            Options {
                cancel: Some(&flag),
                progress: Some(&mut raise),
                ..Options::default()
            },
        );
        assert!(done.cancelled);
        assert_eq!(done.message, "Cancelled");
        assert!(done.results.is_empty() && done.undo.is_empty());
        assert_eq!(std::fs::read_dir(dir.join("into")).unwrap().count(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn progress_reaches_the_totals() {
        let dir = scratch("progress");
        std::fs::write(dir.join("a"), vec![1u8; 100_000]).unwrap();
        std::fs::write(dir.join("b"), vec![1u8; 50_000]).unwrap();
        std::fs::create_dir(dir.join("into")).unwrap();
        let mut last = Progress::default();
        let mut watch = |progress: &Progress| last = progress.clone();
        let done = run_with(
            Op::Copy(vec![dir.join("a"), dir.join("b")], dir.join("into")),
            Options {
                progress: Some(&mut watch),
                ..Options::default()
            },
        );
        assert_eq!(done.results.len(), 2);
        assert_eq!((last.bytes, last.total_bytes), (150_000, 150_000));
        assert_eq!((last.items, last.total_items), (2, 2));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn undo_records_say_what_went_where() {
        let dir = scratch("undo");
        std::fs::create_dir(dir.join("into")).unwrap();
        std::fs::write(dir.join("a"), "a").unwrap();
        let copied = run(Op::Copy(vec![dir.join("a")], dir.join("into")));
        assert_eq!(
            copied.undo,
            vec![Undo::Created {
                path: dir.join("into/a")
            }]
        );
        let moved = run(Op::Move(vec![dir.join("a")], dir.join("into")));
        assert_eq!(
            moved.undo,
            vec![Undo::Moved {
                from: dir.join("a"),
                to: dir.join("into/a 2")
            }]
        );
        let renamed = run(Op::Rename(dir.join("into/a 2"), "b".into()));
        assert_eq!(renamed.results, vec![dir.join("into/b")]);
        assert_eq!(
            renamed.undo,
            vec![Undo::Moved {
                from: dir.join("into/a 2"),
                to: dir.join("into/b")
            }]
        );
        let bad = run(Op::Rename(dir.join("into/b"), "x/y".into()));
        assert_eq!(bad.errors.len(), 1);
        let taken = run(Op::Rename(dir.join("into/b"), "a".into()));
        assert_eq!(taken.errors.len(), 1);
        assert!(dir.join("into/b").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_name_that_is_not_utf8_survives_copy_trash_and_restore_through_ops() {
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        let dir = scratch("bytes");
        let trash = dir.join("Trash");
        std::fs::create_dir(dir.join("into")).unwrap();
        let odd = OsString::from_vec(b"bad\xff\xfebytes.bin".to_vec());
        std::fs::write(dir.join(&odd), "payload").unwrap();
        let options = || Options {
            home_trash: Some(&trash),
            choices: &[],
            ..Options::default()
        };

        let copied = run_with(Op::Copy(vec![dir.join(&odd)], dir.join("into")), options());
        assert_eq!(copied.results, vec![dir.join("into").join(&odd)]);
        let again = run_with(Op::Copy(vec![dir.join(&odd)], dir.join("into")), options());
        assert_eq!(
            again.results[0].file_name().unwrap().as_bytes(),
            b"bad\xff\xfebytes 2.bin"
        );

        let trashed = run_with(
            Op::Trash(copied.results.clone(), "2026-10-17T18:30:00".into()),
            options(),
        );
        assert!(trashed.errors.is_empty(), "{:?}", trashed.errors);
        let Some(Undo::Trashed(item)) = trashed.undo.first().cloned() else {
            panic!("{:?}", trashed.undo)
        };
        assert!(!copied.results[0].exists());
        let back = run_with(Op::Restore(vec![item]), options());
        assert_eq!(back.results, copied.results);
        assert_eq!(std::fs::read(&back.results[0]).unwrap(), b"payload");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn trashing_where_there_is_no_trash_is_its_own_outcome() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("notrash");
        let locked = dir.join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).unwrap();
        std::fs::write(dir.join("f"), "x").unwrap();
        let home = locked.join("Trash");
        let done = run_with(
            Op::Trash(vec![dir.join("f")], "2026-10-17T18:30:00".into()),
            Options {
                home_trash: Some(&home),
                choices: &[],
                ..Options::default()
            },
        );
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
        // Root may make the folder after all.
        if done.errors.is_empty() {
            return;
        }
        assert_eq!(done.no_trash, vec![dir.join("f")]);
        assert!(dir.join("f").exists() && done.undo.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn remove_deletes_for_good_and_leaves_no_undo() {
        let dir = scratch("remove");
        std::fs::create_dir_all(dir.join("d/inner")).unwrap();
        std::fs::write(dir.join("d/inner/a"), "a").unwrap();
        std::fs::write(dir.join("f"), "f").unwrap();
        let done = run(Op::Remove(vec![
            dir.join("d"),
            dir.join("f"),
            dir.join("gone"),
        ]));
        assert!(!dir.join("d").exists() && !dir.join("f").exists());
        assert_eq!(done.errors.len(), 1, "the missing one is reported");
        assert!(done.undo.is_empty());
        assert_eq!(done.message, "Deleted 2 items");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_drag_copies_to_another_disk_and_moves_on_the_same_one() {
        let dir = scratch("drag");
        let a = dir.join("a");
        std::fs::write(&a, "a").unwrap();
        std::fs::create_dir(dir.join("into")).unwrap();
        let is_copy = |op: Op| matches!(op, Op::Copy(..));
        let drag =
            |into: &Path, ctrl, shift| drag_op(vec![a.clone()], into.to_path_buf(), ctrl, shift);
        assert!(!is_copy(drag(&dir.join("into"), false, false)));
        assert!(is_copy(drag(&dir.join("into"), true, false)));
        let far = Path::new("/dev/shm").join(format!("autark-ops-drag-{}", std::process::id()));
        if std::fs::create_dir_all(&far).is_ok() && !files::same_disk(&a, &far) {
            assert!(is_copy(drag(&far, false, false)), "another disk copies");
            assert!(!is_copy(drag(&far, false, true)), "Shift moves anyway");
            // The original is still there after a plain drag.
            let done = run(drag(&far, false, false));
            assert!(a.exists() && far.join("a").exists(), "{:?}", done.errors);
        }
        let _ = std::fs::remove_dir_all(&far);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn sources(done: &Done) -> Vec<PathBuf> {
        let again = done.again.as_ref().expect("something to try again");
        again.sources().map(Path::to_path_buf).collect()
    }

    /// Every file and folder under `dir`, sorted, with what the files hold.
    fn tree(dir: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
        let mut all = Vec::new();
        let mut folders = vec![dir.to_path_buf()];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(&folder).unwrap() {
                let path = entry.unwrap().path();
                let folder = path.is_dir();
                all.push((
                    path.strip_prefix(dir).unwrap().to_path_buf(),
                    (!folder).then(|| std::fs::read(&path).unwrap_or_default()),
                ));
                if folder {
                    folders.push(path);
                }
            }
        }
        all.sort();
        all
    }

    fn mode(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    fn retry(done: &Done, trash: &Path) -> Done {
        run_with(
            Op::Again(done.again.clone().expect("something to try again")),
            Options {
                home_trash: Some(trash),
                ..Options::default()
            },
        )
    }

    /// `src` with a file and a folder that copy, and one of each that cannot be read until [`readable`].
    fn half_readable(name: &str) -> PathBuf {
        let dir = scratch(name);
        std::fs::create_dir_all(dir.join("src/d/sub")).unwrap();
        std::fs::create_dir_all(dir.join("into")).unwrap();
        for file in ["good", "bad", "d/one", "d/two", "d/sub/three"] {
            std::fs::write(dir.join("src").join(file), file).unwrap();
        }
        mode(&dir.join("src/bad"), 0o000);
        mode(&dir.join("src/d/two"), 0o000);
        dir
    }

    fn readable(dir: &Path) {
        mode(&dir.join("src/bad"), 0o644);
        mode(&dir.join("src/d/two"), 0o644);
    }

    fn three(dir: &Path) -> Vec<PathBuf> {
        ["good", "bad", "d"]
            .map(|name| dir.join("src").join(name))
            .to_vec()
    }

    #[test]
    fn try_again_brings_only_what_did_not_go_and_doubles_nothing() {
        let dir = half_readable("again");
        let trash = dir.join("Trash");
        let done = run(Op::Copy(three(&dir), dir.join("into")));
        assert!(!done.errors.is_empty(), "root reads it anyway");
        assert_eq!(sources(&done), [dir.join("src/bad"), dir.join("src/d")]);
        let went = std::fs::metadata(dir.join("into/good")).unwrap().ino();
        readable(&dir);
        let done = retry(&done, &trash);
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        assert_eq!(done.again, None);
        assert_eq!(
            tree(&dir.join("into")),
            tree(&dir.join("src")),
            "and no “name 2”"
        );
        assert_eq!(
            std::fs::metadata(dir.join("into/good")).unwrap().ino(),
            went
        );
        assert_eq!(done.results, vec![dir.join("into/bad"), dir.join("into/d")]);
        let made: Vec<PathBuf> = vec![dir.join("into/bad"), dir.join("into/d/two")];
        let made: Vec<Undo> = made
            .into_iter()
            .map(|path| Undo::Created { path })
            .collect();
        assert_eq!(done.undo, made, "only what this run made");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn try_again_that_fails_again_can_be_tried_once_more() {
        let dir = half_readable("again-again");
        let trash = dir.join("Trash");
        let done = run(Op::Copy(three(&dir), dir.join("into")));
        let done = retry(&done, &trash);
        assert_eq!(sources(&done), [dir.join("src/bad"), dir.join("src/d")]);
        assert_eq!(std::fs::read_dir(dir.join("into")).unwrap().count(), 2);
        readable(&dir);
        let done = retry(&done, &trash);
        assert_eq!(done.again, None);
        assert_eq!(tree(&dir.join("into")), tree(&dir.join("src")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_folder_copy_that_was_taken_away_is_made_whole_again() {
        let dir = half_readable("again-gone-target");
        let done = run(Op::Copy(vec![dir.join("src/d")], dir.join("into")));
        std::fs::remove_dir_all(dir.join("into/d")).unwrap();
        readable(&dir);
        let done = retry(&done, &dir.join("Trash"));
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        assert_eq!(tree(&dir.join("into/d")), tree(&dir.join("src/d")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn try_again_does_not_write_over_a_file_that_came_in_the_meantime() {
        let dir = half_readable("again-taken");
        let done = run(Op::Copy(vec![dir.join("src/bad")], dir.join("into")));
        std::fs::write(dir.join("into/bad"), "someone else's").unwrap();
        readable(&dir);
        let done = retry(&done, &dir.join("Trash"));
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        assert_eq!(text(&dir, "into/bad").as_deref(), Some("someone else's"));
        assert_eq!(text(&dir, "into/bad 2").as_deref(), Some("bad"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_source_gone_since_is_said_and_left_out() {
        let dir = half_readable("again-gone");
        let done = run(Op::Copy(three(&dir), dir.join("into")));
        readable(&dir);
        std::fs::remove_file(dir.join("src/bad")).unwrap();
        let done = retry(&done, &dir.join("Trash"));
        assert_eq!(done.errors, ["“bad” is gone, so it was left out"]);
        assert_eq!(done.again, None);
        assert_eq!(text(&dir, "into/d/two").as_deref(), Some("d/two"));
        assert_eq!(text(&dir, "into/bad"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_move_keeps_each_source_until_it_is_there_and_try_again_moves_it() {
        // Across disks, where a move is a copy and then a removal.
        let dir = half_readable("again-move");
        let far = Path::new("/dev/shm").join(format!("autark-ops-again-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&far);
        std::fs::create_dir_all(&far).unwrap();
        assert!(
            !files::same_disk(&dir.join("src"), &far),
            "this needs two disks"
        );
        let mut before = tree(&dir.join("src"));
        let done = run(Op::Move(three(&dir), far.clone()));
        assert_eq!(sources(&done), [dir.join("src/bad"), dir.join("src/d")]);
        assert_eq!(
            tree(&far),
            [("good".into(), Some(b"good".to_vec()))],
            "nothing half there"
        );
        assert!(dir.join("src/d/one").exists() && dir.join("src/bad").exists());
        readable(&dir);
        let done = retry(&done, &dir.join("Trash"));
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        for (path, holds) in &mut before {
            // What could not be read then can be now.
            if holds.is_some() {
                *holds = Some(path.to_string_lossy().into_owned().into_bytes());
            }
        }
        assert_eq!(tree(&far), before);
        assert_eq!(tree(&dir.join("src")), []);
        std::fs::remove_dir_all(&far).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_cancelled_emptying_leaves_what_it_had_not_reached_in_the_trash() {
        let dir = scratch("empty-cancel");
        let trash = dir.join("Trash");
        for name in ["one", "two", "three"] {
            std::fs::write(dir.join(name), name).unwrap();
            files::trash_item(&dir.join(name), "2026-12-31T10:00:00", &trash).unwrap();
        }
        let items = files::trashed_in(&trash, &[]);
        let flag = AtomicBool::new(false);
        // The first report comes with the first item gone.
        let mut raise = |_: &Progress| flag.store(true, std::sync::atomic::Ordering::Relaxed);
        let done = run_with(
            Op::Delete(items),
            Options {
                cancel: Some(&flag),
                progress: Some(&mut raise),
                home_trash: Some(&trash),
                ..Options::default()
            },
        );
        assert!(
            done.cancelled && done.errors.is_empty(),
            "{:?}",
            done.errors
        );
        assert_eq!(files::trashed_in(&trash, &[]).len(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_cancelled_move_to_another_disk_leaves_the_source_and_nothing_half_there() {
        let dir = scratch("again-cancel");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/big"), vec![1u8; 3 << 20]).unwrap();
        let far = Path::new("/dev/shm").join(format!("autark-ops-cancel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&far);
        std::fs::create_dir_all(&far).unwrap();
        let flag = AtomicBool::new(false);
        let mut raise = |progress: &Progress| {
            if progress.bytes > 0 {
                flag.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        };
        let done = run_with(
            Op::Move(vec![dir.join("src/big")], far.clone()),
            Options {
                cancel: Some(&flag),
                progress: Some(&mut raise),
                ..Options::default()
            },
        );
        assert!(done.cancelled);
        assert_eq!(done.again, None, "a cancel is not tried again");
        assert_eq!(tree(&far), []);
        assert_eq!(
            std::fs::metadata(dir.join("src/big")).unwrap().len(),
            3 << 20
        );
        std::fs::remove_dir_all(&far).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn try_again_keeps_the_answer_to_a_taken_name() {
        let dir = half_readable("again-answers");
        let trash = dir.join("Trash");
        std::fs::write(dir.join("into/bad"), "old bad").unwrap();
        std::fs::write(dir.join("into/good"), "old good").unwrap();
        for (answer, kept) in [(Clash::Replace, None), (Clash::KeepBoth, Some("old bad"))] {
            mode(&dir.join("src/bad"), 0o000);
            std::fs::write(dir.join("into/bad"), "old bad").unwrap();
            let done = run_with(
                Op::Copy(vec![dir.join("src/bad")], dir.join("into")),
                Options {
                    choices: &[(dir.join("src/bad"), answer)],
                    home_trash: Some(&trash),
                    ..Options::default()
                },
            );
            assert_eq!(text(&dir, "into/bad").as_deref(), Some("old bad"));
            mode(&dir.join("src/bad"), 0o644);
            let done = retry(&done, &trash);
            assert!(done.errors.is_empty(), "{:?}", done.errors);
            match kept {
                // Replaced: the old one is in the Trash, not deleted.
                None => {
                    assert_eq!(text(&dir, "into/bad").as_deref(), Some("bad"));
                    assert_eq!(text(&dir, "into/bad 2"), None);
                    assert_eq!(text(&trash, "files/bad").as_deref(), Some("old bad"));
                }
                Some(old) => {
                    assert_eq!(text(&dir, "into/bad").as_deref(), Some(old));
                    assert_eq!(text(&dir, "into/bad 2").as_deref(), Some("bad"));
                }
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn try_again_of_a_merge_finishes_it_and_replaces_nothing_twice() {
        let dir = two_folders("again-merge");
        let trash = dir.join("Trash");
        mode(&dir.join("src/d/sub/x"), 0o000);
        let done = run_with(
            Op::Copy(vec![dir.join("src/d")], dir.join("into")),
            Options {
                clash: Clash::Merge,
                home_trash: Some(&trash),
                ..Options::default()
            },
        );
        assert_eq!(sources(&done), [dir.join("src/d/sub/x")]);
        mode(&dir.join("src/d/sub/x"), 0o644);
        let done = retry(&done, &trash);
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        assert_eq!(text(&dir, "into/d/sub/x").as_deref(), Some("new x"));
        assert_eq!(text(&dir, "into/d/a").as_deref(), Some("new a"));
        assert_eq!(text(&dir, "into/d/b").as_deref(), Some("old b"));
        assert_eq!(text(&dir, "into/d/sub/y").as_deref(), Some("old y"));
        // The one replaced file, once: `a` was not copied a second time over itself.
        assert_eq!(std::fs::read_dir(trash.join("files")).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_merged_move_takes_its_folder_only_once_all_of_it_went() {
        let dir = two_folders("again-merge-move");
        let trash = dir.join("Trash");
        mode(&dir.join("src/d/sub"), 0o555);
        let done = run_with(
            Op::Move(vec![dir.join("src/d")], dir.join("into")),
            Options {
                clash: Clash::Merge,
                home_trash: Some(&trash),
                ..Options::default()
            },
        );
        assert!(dir.join("src/d/sub/x").exists(), "root moves it anyway");
        // Still stuck: nothing is taken away.
        let done = retry(&done, &trash);
        assert!(dir.join("src/d/sub/x").exists());
        mode(&dir.join("src/d/sub"), 0o755);
        let done = retry(&done, &trash);
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        assert_eq!(text(&dir, "into/d/sub/x").as_deref(), Some("new x"));
        assert!(!dir.join("src/d").exists(), "all of it went");
        assert_eq!(done.again, None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_copy_refused_for_room_can_be_tried_again() {
        let dir = scratch("again-room");
        std::fs::create_dir(dir.join("into")).unwrap();
        std::fs::write(dir.join("a"), "a").unwrap();
        let huge = std::fs::File::create(dir.join("huge")).unwrap();
        // Under the 16 TB an ext4 file may have, and more than any test machine has free.
        huge.set_len(1 << 43).unwrap();
        let both = vec![dir.join("a"), dir.join("huge")];
        let done = run(Op::Copy(both.clone(), dir.join("into")));
        assert!(
            done.errors[0].starts_with("There isn't room"),
            "{:?}",
            done.errors
        );
        assert_eq!(sources(&done), both);
        huge.set_len(1).unwrap();
        let done = retry(&done, &dir.join("Trash"));
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        assert_eq!(std::fs::read_dir(dir.join("into")).unwrap().count(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A scratch folder on another disk than [`scratch`]'s.
    fn far_scratch(name: &str) -> PathBuf {
        let dir = Path::new("/dev/shm").join(format!("autark-ops-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn holds(dir: &Path) -> Vec<PathBuf> {
        let mut paths: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        paths.sort();
        paths
    }

    /// Replaces `into/a` ("old") with `a` ("new"), doing `meanwhile` once, while the new one is written.
    fn replace_meanwhile(dir: &Path, meanwhile: impl Fn(&Path)) -> Done {
        std::fs::create_dir(dir.join("into")).unwrap();
        std::fs::write(dir.join("into/a"), "old").unwrap();
        std::fs::write(dir.join("a"), "new").unwrap();
        let into = dir.join("into");
        let mut waiting = true;
        let mut watch = |progress: &Progress| {
            if progress.bytes > 0 && std::mem::replace(&mut waiting, false) {
                meanwhile(&into);
            }
        };
        run_with(
            Op::Copy(vec![dir.join("a")], into.clone()),
            Options {
                clash: Clash::Replace,
                progress: Some(&mut watch),
                home_trash: Some(&dir.join("Trash")),
                ..Options::default()
            },
        )
    }

    #[test]
    fn another_jobs_hidden_file_is_left_alone() {
        let dir = scratch("theirs");
        let done = replace_meanwhile(&dir, |into| {
            std::fs::write(into.join(".a.autark-new"), "theirs").unwrap();
        });
        assert_eq!(text(&dir, "into/.a.autark-new").as_deref(), Some("theirs"));
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        assert_eq!(text(&dir, "into/a").as_deref(), Some("new"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failed_replace_never_takes_a_file_this_run_did_not_make() {
        let dir = scratch("not-mine");
        // Someone takes this run's own hidden name while it copies.
        let done = replace_meanwhile(&dir, |into| {
            let part = holds(into)
                .into_iter()
                .find(|path| path.extension().is_some_and(|end| end == "autark-part"))
                .expect("the copy is under way");
            std::fs::write(part.with_extension(""), "theirs").unwrap();
        });
        assert!(!done.errors.is_empty());
        assert_eq!(text(&dir, "into/a").as_deref(), Some("old"));
        let left: Vec<_> = holds(&dir.join("into"))
            .iter()
            .map(|path| std::fs::read_to_string(path).unwrap())
            .collect();
        assert_eq!(left, ["theirs", "old"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_name_taken_in_the_middle_of_a_swap_is_not_written_over_and_both_files_are_named() {
        let dir = scratch("swap-taken");
        BETWEEN.set(Some(|real| std::fs::write(real, "theirs").unwrap()));
        let done = replace_meanwhile(&dir, |_| {});
        BETWEEN.set(None);
        assert_eq!(text(&dir, "into/a").as_deref(), Some("theirs"));
        let said = done.errors.join("\n");
        let mut kept = Vec::new();
        for path in holds(&dir.join("into")) {
            if path != dir.join("into/a") {
                assert!(said.contains(&path.display().to_string()), "{said}");
                kept.push(std::fs::read_to_string(path).unwrap());
            }
        }
        kept.sort();
        assert_eq!(kept, ["new", "old"]);
        assert!(done.results.is_empty() && done.undo.is_empty());
        assert_eq!(done.again, None, "trying again would ask for a third one");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_put_back_that_fails_says_where_both_files_are() {
        let dir = scratch("stuck");
        KEEP_FAILS.set(Some(|into| mode(into, 0o500)));
        let done = replace_with_no_trash(&dir, false);
        KEEP_FAILS.set(None);
        mode(&dir.join("into"), 0o755);
        let held = holds(&dir.join("into"));
        // Running as root nothing is refused.
        if text(&dir, "into/a").as_deref() == Some("new") {
            let said = done.errors.join("\n");
            for path in &held {
                assert!(said.contains(&path.display().to_string()), "{said}");
            }
            assert_eq!(held.len(), 2);
            assert!(done.undo.is_empty() && done.again.is_none());
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn try_again_says_a_file_whose_name_was_taken_did_not_go_and_keeps_theirs() {
        let dir = half_readable("again-inner-taken");
        let trash = dir.join("Trash");
        let done = run(Op::Copy(vec![dir.join("src/d")], dir.join("into")));
        mode(&dir.join("src/d/two"), 0o644);
        std::fs::write(dir.join("into/d/two"), "theirs").unwrap();
        let done = retry(&done, &trash);
        assert_eq!(done.errors.len(), 1, "{:?}", done.errors);
        assert!(done.errors[0].contains("“two”"), "{:?}", done.errors);
        assert_eq!(text(&dir, "into/d/two").as_deref(), Some("theirs"));
        assert_eq!(sources(&done), [dir.join("src/d")], "still to be done");
        std::fs::remove_file(dir.join("into/d/two")).unwrap();
        let done = retry(&done, &trash);
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        assert_eq!(text(&dir, "into/d/two"), text(&dir, "src/d/two"));
        assert_eq!(done.again, None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn try_again_says_a_file_inside_that_is_gone_since() {
        let dir = half_readable("again-inner-gone");
        let done = run(Op::Copy(vec![dir.join("src/d")], dir.join("into")));
        std::fs::remove_file(dir.join("src/d/two")).unwrap();
        let done = retry(&done, &dir.join("Trash"));
        assert_eq!(done.errors, ["“two” is gone, so it was left out"]);
        assert_eq!(done.again, None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_folder_moved_onto_itself_through_a_link_loses_nothing() {
        let dir = scratch("self-link");
        std::fs::create_dir_all(dir.join("p/d/empty")).unwrap();
        std::fs::write(dir.join("p/d/f"), "f").unwrap();
        std::os::unix::fs::symlink(dir.join("p"), dir.join("link")).unwrap();
        let done = run_with(
            Op::Move(vec![dir.join("p/d")], dir.join("link")),
            Options {
                clash: Clash::Merge,
                home_trash: Some(&dir.join("Trash")),
                ..Options::default()
            },
        );
        assert!(dir.join("p/d/empty").is_dir(), "{:?}", done.errors);
        assert_eq!(text(&dir, "p/d/f").as_deref(), Some("f"));
        assert!(!done.errors.is_empty(), "it is refused");
        assert!(done.undo.is_empty() && done.again.is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_replacing_move_whose_original_stays_can_be_undone() {
        for no_trash in [false, true] {
            let dir = scratch("leftover-undo");
            let far = far_scratch("leftover-undo");
            std::fs::create_dir(far.join("locked")).unwrap();
            std::fs::write(far.join("locked/a"), "new").unwrap();
            mode(&far.join("locked"), 0o500);
            std::fs::create_dir(dir.join("into")).unwrap();
            std::fs::write(dir.join("into/a"), "old").unwrap();
            if no_trash {
                std::fs::write(dir.join("Trash"), "in the way").unwrap();
            }
            let done = run_with(
                Op::Move(vec![far.join("locked/a")], dir.join("into")),
                Options {
                    clash: Clash::Replace,
                    home_trash: Some(&dir.join("Trash")),
                    ..Options::default()
                },
            );
            mode(&far.join("locked"), 0o700);
            // Running as root the original is removed anyway.
            if !done.errors.is_empty() {
                assert_eq!(text(&dir, "into/a").as_deref(), Some("new"));
                assert_eq!(text(&far, "locked/a").as_deref(), Some("new"));
                let said = done.errors.join("\n");
                assert!(
                    said.contains(&dir.join("into/a").display().to_string()),
                    "{said}"
                );
                assert!(!said.contains("autark-new"), "{said}");
                let made = Undo::Created {
                    path: dir.join("into/a"),
                };
                if no_trash {
                    assert!(
                        matches!(
                            done.undo.as_slice(),
                            [Undo::Moved { from, .. }, Undo::Moved { to, .. }]
                                if *from == dir.join("into/a") && *to == dir.join("into/a")
                        ),
                        "{:?}",
                        done.undo
                    );
                } else {
                    assert!(
                        matches!(done.undo.as_slice(), [Undo::Trashed(_), new] if *new == made),
                        "{:?}",
                        done.undo
                    );
                }
                assert_eq!(done.again, None);
            }
            std::fs::remove_dir_all(&far).unwrap();
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn try_again_fills_a_read_only_folder_and_leaves_it_read_only() {
        let dir = half_readable("again-read-only");
        mode(&dir.join("src/d"), 0o555);
        let done = run(Op::Copy(vec![dir.join("src/d")], dir.join("into")));
        mode(&dir.join("src/d/two"), 0o644);
        let done = retry(&done, &dir.join("Trash"));
        let held = std::fs::metadata(dir.join("into/d")).unwrap();
        let mode_after = std::os::unix::fs::PermissionsExt::mode(&held.permissions()) & 0o777;
        mode(&dir.join("src/d"), 0o755);
        mode(&dir.join("into/d"), 0o755);
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        assert_eq!(text(&dir, "into/d/two"), text(&dir, "src/d/two"));
        assert_eq!(mode_after, 0o555);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    #[ignore = "needs the small disk of DISK=small tests/look/files.sh"]
    fn a_disk_that_fills_up_mid_copy_leaves_nothing_half_there() {
        // `DISK=small tests/look/files.sh test fills_up`
        let Some(stick) = std::env::var_os("FILES_DISK").map(PathBuf::from) else {
            eprintln!("skipped: run with DISK=small");
            return;
        };
        if autark_common::kit::disk_space(&stick).is_none_or(|(free, _)| free > 30 << 20) {
            eprintln!("skipped: run with DISK=small");
            return;
        }
        let dir = scratch("fills-up");
        std::fs::create_dir(stick.join("into")).unwrap();
        std::fs::write(stick.join("into/big"), "old").unwrap();
        std::fs::write(dir.join("big"), vec![7u8; 8 << 20]).unwrap();
        let filler = stick.join("filler");
        let mut waiting = true;
        let mut fill_up = |progress: &Progress| {
            if progress.bytes > 0 && std::mem::replace(&mut waiting, false) {
                use std::io::Write;
                let mut file = std::fs::File::create(&filler).unwrap();
                for piece in [1 << 20, 4096] {
                    while file.write_all(&vec![1u8; piece]).is_ok() {}
                }
            }
        };
        let done = run_with(
            Op::Move(vec![dir.join("big")], stick.join("into")),
            Options {
                clash: Clash::Replace,
                progress: Some(&mut fill_up),
                home_trash: Some(&dir.join("Trash")),
                ..Options::default()
            },
        );
        assert!(!waiting, "the disk was filled mid-copy");
        let said = done.errors.join("\n");
        assert!(said.contains("No space"), "{said}");
        assert_eq!(text(&stick, "into/big").as_deref(), Some("old"));
        assert_eq!(holds(&stick.join("into")), [stick.join("into/big")]);
        assert_eq!(std::fs::metadata(dir.join("big")).unwrap().len(), 8 << 20);
        assert_eq!(sources(&done), [dir.join("big")]);
        std::fs::remove_file(&filler).unwrap();
        let done = retry(&done, &dir.join("Trash"));
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        assert_eq!(
            std::fs::read(stick.join("into/big")).unwrap(),
            vec![7u8; 8 << 20]
        );
        assert!(!dir.join("big").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_move_that_takes_only_part_of_the_original_says_so_and_keeps_no_record_of_it() {
        for (replacing, no_trash) in [(false, false), (true, false), (true, true)] {
            let dir = scratch("part-gone");
            let far = far_scratch("part-gone");
            std::fs::create_dir_all(far.join("shut/d")).unwrap();
            std::fs::write(far.join("shut/d/a"), "new").unwrap();
            // The folder can be emptied but not taken away.
            mode(&far.join("shut"), 0o500);
            std::fs::create_dir(dir.join("into")).unwrap();
            if replacing {
                std::fs::create_dir(dir.join("into/d")).unwrap();
                std::fs::write(dir.join("into/d/old"), "old").unwrap();
            }
            if no_trash {
                std::fs::write(dir.join("Trash"), "in the way").unwrap();
            }
            let done = run_with(
                Op::Move(vec![far.join("shut/d")], dir.join("into")),
                Options {
                    clash: Clash::Replace,
                    home_trash: Some(&dir.join("Trash")),
                    ..Options::default()
                },
            );
            mode(&far.join("shut"), 0o700);
            // Running as root it is taken away anyway.
            if !done.errors.is_empty() {
                let said = done.errors.join("\n");
                let part = format!(
                    "part of it was moved; everything copied is at {}",
                    dir.join("into/d").display()
                );
                assert!(said.contains(&part), "{said}");
                assert!(!far.join("shut/d/a").exists(), "part of it did go");
                assert_eq!(text(&dir, "into/d/a").as_deref(), Some("new"));
                assert!(done.undo.is_empty(), "{:?}", done.undo);
                assert_eq!(done.again, None);
                if replacing {
                    let old = if no_trash {
                        "into/d 2/old"
                    } else {
                        "Trash/files/d/old"
                    };
                    assert_eq!(text(&dir, old).as_deref(), Some("old"), "never deleted");
                }
            }
            std::fs::remove_dir_all(&far).unwrap();
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn a_refused_replace_whose_original_never_left_leaves_no_hidden_copy() {
        let dir = scratch("whole-refused");
        let far = far_scratch("whole-refused");
        std::fs::create_dir(far.join("shut")).unwrap();
        std::fs::write(far.join("shut/a"), "new").unwrap();
        mode(&far.join("shut"), 0o500);
        std::fs::create_dir(dir.join("into")).unwrap();
        std::fs::write(dir.join("into/a"), "old").unwrap();
        std::fs::write(dir.join("Trash"), "in the way").unwrap();
        KEEP_FAILS.set(Some(|_| {}));
        let done = run_with(
            Op::Move(vec![far.join("shut/a")], dir.join("into")),
            Options {
                clash: Clash::Replace,
                home_trash: Some(&dir.join("Trash")),
                ..Options::default()
            },
        );
        KEEP_FAILS.set(None);
        mode(&far.join("shut"), 0o700);
        assert!(!done.errors.is_empty());
        assert_eq!(text(&far, "shut/a").as_deref(), Some("new"));
        assert_eq!(text(&dir, "into/a").as_deref(), Some("old"));
        assert_eq!(holds(&dir.join("into")), [dir.join("into/a")]);
        std::fs::remove_dir_all(&far).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_refused_replace_after_part_of_the_original_went_keeps_the_copy_and_names_it() {
        let dir = scratch("part-refused");
        let far = far_scratch("part-refused");
        std::fs::create_dir_all(far.join("shut/d")).unwrap();
        std::fs::write(far.join("shut/d/a"), "new").unwrap();
        mode(&far.join("shut"), 0o500);
        std::fs::create_dir_all(dir.join("into/d")).unwrap();
        std::fs::write(dir.join("into/d/old"), "old").unwrap();
        std::fs::write(dir.join("Trash"), "in the way").unwrap();
        KEEP_FAILS.set(Some(|_| {}));
        let done = run_with(
            Op::Move(vec![far.join("shut/d")], dir.join("into")),
            Options {
                clash: Clash::Replace,
                home_trash: Some(&dir.join("Trash")),
                ..Options::default()
            },
        );
        KEEP_FAILS.set(None);
        mode(&far.join("shut"), 0o700);
        // Running as root it is taken away whole, and there is nothing to see.
        if !far.join("shut/d/a").exists() && far.join("shut/d").exists() {
            assert_eq!(text(&dir, "into/d/old").as_deref(), Some("old"));
            let said = done.errors.join("\n");
            let at = said
                .split("part of it was moved; everything copied is at ")
                .nth(1)
                .and_then(|rest| rest.lines().next())
                .unwrap_or_else(|| panic!("{said}"));
            assert_eq!(text(Path::new(at), "a").as_deref(), Some("new"), "{said}");
            assert!(done.undo.is_empty() && done.again.is_none());
        }
        std::fs::remove_dir_all(&far).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
