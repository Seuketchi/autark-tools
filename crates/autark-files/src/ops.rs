//! File operations, run off the main thread. Names never clash: a copy or move into a folder
//! that already has the name gets "name 2", as Notes names new notes.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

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
    let mut done = Done::default();
    let mut results = Vec::new();
    let (succeeded, message) = match op {
        Op::Copy(paths, into) => {
            let (bytes, items) = files::measure(&paths);
            tracker.set_totals(bytes, items);
            match room(&paths, &into, bytes) {
                Err(why) => done.errors.push(why),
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
                Err(why) => done.errors.push(why),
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
    };
    tracker.finish();
    done.cancelled = tracker.cancelled;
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

/// How a copy or move deals with names that are taken, and where the old files go.
struct Plan<'a> {
    clash: Clash,
    /// Sources with an answer of their own.
    choices: &'a [(PathBuf, Clash)],
    /// The home Trash: a replaced file goes there.
    home: &'a Path,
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
        // When replacing: the name the new one gets once it is whole. Until then it is made under a hidden name
        // and the old one stays where it is, so a crash or a closed app half way leaves the old one untouched.
        let mut replacing = None;
        if target.symlink_metadata().is_ok() {
            // Copying a file onto itself can only mean a second copy.
            let policy = if !moving && target == *path {
                Clash::KeepBoth
            } else {
                plan.choices
                    .iter()
                    .find_map(|(source, clash)| (source == path).then_some(*clash))
                    .unwrap_or(plan.clash)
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
                    let mut new_name = OsString::from(".");
                    new_name.push(file_name);
                    new_name.push(".autark-new");
                    replacing = Some(std::mem::replace(
                        &mut target,
                        files::free_name_os(into, &new_name),
                    ));
                }
            }
        }
        let (skipped, errors) = (tracker.skipped.len(), tracker.errors.len());
        let mut result = if moving {
            files::move_item(path, &target, tracker)
        } else {
            files::copy_item(path, &target, tracker)
        };
        let whole = tracker.skipped.len() == skipped && tracker.errors.len() == errors;
        // A move across disks whose original couldn't be removed afterwards: the copy is all there.
        let complete = result.is_ok() || std::mem::take(&mut tracker.leftover);
        for (inner, err) in tracker.errors.drain(errors..) {
            fail(done, verb, &inner, &err);
        }
        let mut made = target.symlink_metadata().is_ok();
        // Whether Undo may take the new one away: not when the old one could not be kept, for
        // then Undo would leave nothing at all.
        let mut undoable = true;
        if let Some(real) = replacing {
            // The new one is whole under its hidden name. Only now the old one steps aside, the new one takes
            // its name, and the old one goes to the Trash. A new one that isn't all there (a lone FIFO makes
            // nothing, and a tree that lost files is no replacement) is taken away, and the old one never moved.
            if complete && made && whole {
                let mut held_name = OsString::from(".");
                held_name.push(file_name);
                held_name.push(".autark-replaced");
                let held = files::free_name_os(into, &held_name);
                let swapped = std::fs::rename(&real, &held).and_then(|()| {
                    std::fs::rename(&target, &real).inspect_err(|_| {
                        let _ = std::fs::rename(&held, &real);
                    })
                });
                match swapped {
                    Err(err) => {
                        if !moving {
                            let _ = files::remove_tree(&target);
                        } else {
                            // The moved one is only here: put it back where it came from.
                            let _ = std::fs::rename(&target, path);
                        }
                        made = false;
                        result = Err(err);
                    }
                    Ok(()) => {
                        target = real;
                        // It goes to the Trash under its own name, and ahead of the new one in the undo records,
                        // so that Undo takes the new one away first and then puts the old one back.
                        match files::trash_item_as(&held, &target, &stamp(), plan.home) {
                            Ok(item) => done.undo.push(Undo::Trashed(item)),
                            // No Trash for it: it was to be replaced, so it is deleted, and nothing in the
                            // history brings it back.
                            Err(err) => {
                                undoable = false;
                                if let Err(err) = files::remove_tree(&held) {
                                    fail(done, "remove the old", &target, &err);
                                }
                                done.errors.push(format!(
                                    "Replaced “{}”, but the old one couldn't be kept: {err}",
                                    name(&target)
                                ));
                            }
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
        match result {
            // A lone special file is skipped: nothing was made, so there is nothing to report.
            Ok(()) if !made => {}
            Ok(()) => {
                if undoable {
                    done.undo.push(if moving {
                        Undo::Moved {
                            from: path.clone(),
                            to: target.clone(),
                        }
                    } else {
                        Undo::Created {
                            path: target.clone(),
                        }
                    });
                }
                results.push(target);
            }
            Err(_) if tracker.cancelled => break,
            Err(err) => fail(done, verb, path, &err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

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

    #[test]
    fn a_replace_whose_old_file_cannot_be_trashed_cannot_be_undone_and_says_so() {
        let dir = scratch("replace-no-trash");
        std::fs::create_dir(dir.join("into")).unwrap();
        std::fs::write(dir.join("into/a"), "old").unwrap();
        std::fs::write(dir.join("a"), "new").unwrap();
        // A Trash that cannot be made: its place is taken by a file.
        std::fs::write(dir.join("trash"), "in the way").unwrap();
        let done = run_with(
            Op::Copy(vec![dir.join("a")], dir.join("into")),
            Options {
                clash: Clash::Replace,
                home_trash: Some(&dir.join("trash")),
                choices: &[],
                ..Options::default()
            },
        );
        // The new file is in place and the old one is gone, so Undo must not take the new one away.
        assert_eq!(std::fs::read(dir.join("into/a")).unwrap(), b"new");
        assert_eq!(std::fs::read_dir(dir.join("into")).unwrap().count(), 1);
        assert!(done.undo.is_empty(), "{:?}", done.undo);
        assert_eq!(done.results, vec![dir.join("into/a")]);
        assert!(
            done.errors
                .iter()
                .any(|error| error.contains("the old one couldn't be kept")),
            "{:?}",
            done.errors
        );
        std::fs::remove_dir_all(&dir).unwrap();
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
                names
                    .iter()
                    .any(|name| name == ".a.txt.autark-new.autark-part")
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
}
