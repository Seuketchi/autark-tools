//! Storage: how full each mounted disk is, what the Trash and cache hold, and the biggest folders in your home. Sizes of
//! folders are worked out in the background (`du` can take a while on a big disk), so the pane opens at once.
//!
//! Clean up: the Trash, the cache (`~/.cache`), and `autark-reclaim`, the cleaner behind the "Free up space" notice.
//! The last two never delete on the first press: they work out what would go (the cache here, `autark-reclaim --auto` as
//! the dry run it is by default), show it in a dialog, and delete only when that is confirmed. Deleting goes through
//! `autark-reclaim`'s `fsx`, which works through directory descriptors and never follows a link, and leaves alone what
//! `autark-reclaim` never deletes (keys, keyrings, git repositories).

use std::cell::Cell;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;

use autark_common::files::{self, Trashed};
use autark_reclaim::fsx::{Kind, Root};
use autark_reclaim::plan::Env;

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::ui;

mod picture;

pub(super) use picture::FULL;
use picture::{Picture, parts};

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Storage", None));
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let picture = Picture::new(space(&home.to_string_lossy()).unwrap_or_default());
    column.append(&picture.frame);

    // What a clean up did.
    let result = ui::note("");
    result.set_wrap(true);
    result.set_hexpand(true);
    let done = gtk::Box::new(gtk::Orientation::Horizontal, 14);
    done.add_css_class("storage-freed");
    done.append(&gtk::Label::new(Some("✓")));
    done.append(&result);
    done.set_visible(false);
    column.append(&done);
    let problem = ui::note("");
    problem.add_css_class("error");
    problem.set_wrap(true);
    problem.set_visible(false);

    let tidy = ui::group();
    let trash_size = ui::value("Working it out…");
    let empty = gtk::Button::with_label("Empty Trash…");
    let cache_size = ui::value("Working it out…");
    // A size stays on its line: the note beside it gives way.
    trash_size.set_wrap(false);
    cache_size.set_wrap(false);
    // On while emptying runs: a size worked out meanwhile must not turn the button back on.
    let emptying = Rc::new(Cell::new(false));

    let free_up = gtk::Button::with_label("Free up…");
    free_up.add_css_class("small");
    let cleaner = ui::row(
        "Free up space",
        Some(
            "Old downloads, build caches and other leftovers the cleaner knows are safe. You see what goes before it does",
        ),
        &free_up,
    );
    tidy.append(&cleaner);

    let biggest = ui::group();
    let folders = ui::section("Largest folders in your home", None, &biggest);
    folders.set_visible(false);

    // Looks at the home folder, the Trash and the cache, off the main thread. Asked again while it looks, it looks
    // once more when it is done, so what changed meanwhile shows.
    let looking = Rc::new(Cell::new(false));
    let stale = Rc::new(Cell::new(false));
    let measure: Rc<dyn Fn()> = Rc::new({
        let (home, trash_size, empty, emptying, cache_size, biggest, folders, cleaner, free_up) = (
            home.clone(),
            trash_size.clone(),
            empty.clone(),
            emptying.clone(),
            cache_size.clone(),
            biggest.clone(),
            folders.clone(),
            cleaner.clone(),
            free_up.clone(),
        );
        move || {
            if looking.replace(true) {
                stale.set(true);
                return;
            }
            let (home, trash_size, empty, emptying, cache_size, biggest, folders) = (
                home.clone(),
                trash_size.clone(),
                empty.clone(),
                emptying.clone(),
                cache_size.clone(),
                biggest.clone(),
                folders.clone(),
            );
            let (cleaner, free_up, picture, looking, stale) = (
                cleaner.clone(),
                free_up.clone(),
                picture.clone(),
                looking.clone(),
                stale.clone(),
            );
            glib::spawn_future_local(async move {
                loop {
                    stale.set(false);
                    let asked = home.clone();
                    let sizes = gio::spawn_blocking(move || {
                        let trash_bytes = trash_size_of(&files::trashed(&[]));
                        let cache_bytes = folder_size(&asked.join(".cache"));
                        let space = space(&asked.to_string_lossy()).unwrap_or_default();
                        (trash_bytes, cache_bytes, children(&asked), space)
                    })
                    .await;
                    let Ok((trash_bytes, cache_bytes, top, space)) = sizes else {
                        break;
                    };
                    if !emptying.get() {
                        show_trash_size(&trash_size, &empty, trash_bytes);
                    }
                    cache_size.set_label(&if cache_bytes > 0 {
                        size(cache_bytes)
                    } else {
                        "Empty".to_owned()
                    });
                    picture.show(space, parts(space.0, &top, cache_bytes));
                    ui::clear(&biggest);
                    for (name, bytes) in top.into_iter().take(8) {
                        biggest.append(&ui::row(&name, None, &ui::value(&size(bytes))));
                    }
                    folders.set_visible(biggest.first_child().is_some());
                    // A nearly full disk puts the cleaner forward.
                    let full = space.1 > 0 && space.0 as f64 / space.1 as f64 > FULL;
                    for (widget, class) in [
                        (cleaner.upcast_ref::<gtk::Widget>(), "storage-suggest"),
                        (free_up.upcast_ref(), "suggested"),
                    ] {
                        if full {
                            widget.add_css_class(class);
                        } else {
                            widget.remove_css_class(class);
                        }
                    }
                    if !stale.get() {
                        break;
                    }
                }
                looking.set(false);
            });
        }
    });
    let report: Report = {
        let (done, result, problem, measure) = (
            done.clone(),
            result.clone(),
            problem.clone(),
            measure.clone(),
        );
        Rc::new(move |outcome: Result<String, String>| {
            done.set_visible(outcome.is_ok());
            problem.set_visible(outcome.is_err());
            match outcome {
                Ok(text) => result.set_label(&text),
                Err(text) => problem.set_label(&text),
            }
            // Something may be gone either way.
            measure();
        })
    };
    free_up.connect_clicked({
        let report = report.clone();
        move |button| free_up_flow(button, RECLAIM, &report)
    });
    empty.add_css_class("small");
    empty.connect_clicked({
        let (trash_size, report, emptying) = (trash_size.clone(), report.clone(), emptying.clone());
        move |button| empty_trash_flow(button, &trash_size, &report, &emptying)
    });
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    line.append(&trash_size);
    line.append(&empty);
    tidy.append(&ui::row(
        "Trash",
        Some("Shared with Files and every app that moves things to the Trash, on this disk and on drives"),
        &line,
    ));
    let clear = ui::button("Clear…", {
        let (home, cache_size, report) = (home.clone(), cache_size.clone(), report.clone());
        move |button| {
            clear_cache_flow(button, &home, &cache_size, &report);
        }
    });
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    line.append(&cache_size);
    line.append(&clear);
    tidy.append(&ui::row(
        "Caches",
        Some("Thumbnails and downloads apps can fetch again. You see what goes before it does"),
        &line,
    ));
    column.append(&ui::section("Clean up", None, &tidy));
    column.append(&folders);
    column.append(&ui::section("Disks", None, &disks()));
    ui::status_at_top(&column, &problem);

    // Worked out again each time the pane is shown, so what was trashed (or emptied) elsewhere meanwhile shows.
    page.connect_map(move |_| measure());
    page.upcast()
}

/// A row to each mounted disk. Each is asked how full it is on a thread of its own: a network mount that doesn't
/// answer leaves only its own row waiting, not the page.
fn disks() -> gtk::Box {
    let disks = ui::group();
    let table = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    for (target, kind) in mounted(&table) {
        let value = ui::value("Working it out…");
        let row = ui::row(&target, Some(&kind), &value);
        disks.append(&row);
        glib::spawn_future_local(async move {
            let Ok(Some((used, total, _))) = gio::spawn_blocking(move || space(&target)).await
            else {
                return;
            };
            // As df does: a file system with no size is not a disk.
            if total == 0 {
                row.set_visible(false);
                return;
            }
            value.set_label(&format!("{} used of {}", size(used), size(total)));
            if used as f64 / total as f64 > FULL {
                value.add_css_class("warning");
            }
        });
    }
    disks
}

/// File system kinds that hold no files of their own on a disk.
const NOT_DISKS: &[&str] = &[
    "tmpfs",
    "devtmpfs",
    "efivarfs",
    "squashfs",
    "overlay",
    "proc",
    "sysfs",
    "cgroup",
    "cgroup2",
    "devpts",
    "mqueue",
    "debugfs",
    "tracefs",
    "securityfs",
    "pstore",
    "bpf",
    "configfs",
    "fusectl",
    "hugetlbfs",
    "autofs",
    "binfmt_misc",
    "ramfs",
    "nsfs",
    "rpc_pipefs",
    "fuse.portal",
    "fuse.gvfsd-fuse",
];

/// The mounted disks in a mount table (`/proc/self/mountinfo`): where each is mounted and its kind, each device
/// once. Read from the table itself, so a name with spaces stays whole.
fn mounted(table: &str) -> Vec<(String, String)> {
    let mut seen = std::collections::HashSet::new();
    table
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split(' ').collect();
            let dash = fields.iter().position(|field| *field == "-")?;
            let (device, target) = (*fields.get(2)?, *fields.get(4)?);
            let kind = *fields.get(dash + 1)?;
            (!NOT_DISKS.contains(&kind) && seen.insert(device))
                .then(|| (unescape(target), kind.to_owned()))
        })
        .collect()
}

/// A mount table's path with its `\040`-style escapes (space, tab, newline, backslash) turned back.
fn unescape(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let octal = bytes.get(at + 1..at + 4).filter(|digits| {
            bytes[at] == b'\\' && digits.iter().all(|digit| (b'0'..=b'7').contains(digit))
        });
        match octal.and_then(|digits| u8::from_str_radix(std::str::from_utf8(digits).ok()?, 8).ok())
        {
            Some(byte) => {
                out.push(byte);
                at += 4;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The bytes used, in all, and free to write to on the disk at `target`. The free ones are what `df` calls available:
/// some are kept back for root.
pub(super) fn space(target: &str) -> Option<(u64, u64, u64)> {
    let path = std::ffi::CString::new(target).ok()?;
    // SAFETY: statvfs fills in the struct it is given, and the path is a valid C string.
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut stat) } != 0 {
        return None;
    }
    let unit = stat.f_frsize.max(1);
    let blocks = stat.f_blocks;
    Some((
        blocks.saturating_sub(stat.f_bfree).saturating_mul(unit),
        blocks.saturating_mul(unit),
        stat.f_bavail.saturating_mul(unit),
    ))
}

fn folder_size(path: &std::path::Path) -> u64 {
    let output = Command::new("du")
        .args(["-sxb"])
        .arg(path)
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        .unwrap_or_default();
    output
        .split_whitespace()
        .next()
        .and_then(|bytes| bytes.parse().ok())
        .unwrap_or(0)
}

/// Each folder directly in `home`, biggest first (hidden ones left out).
fn children(home: &std::path::Path) -> Vec<(String, u64)> {
    let mut found: Vec<(String, u64)> = std::fs::read_dir(home)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            entry.file_type().is_ok_and(|kind| kind.is_dir())
                && !entry.file_name().to_string_lossy().starts_with('.')
        })
        .map(|entry| {
            (
                entry.file_name().to_string_lossy().into_owned(),
                folder_size(&entry.path()),
            )
        })
        .collect();
    found.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    found
}

/// A size as GLib says it, without an empty tenth: "96 GB", "1.4 GB".
fn size(bytes: u64) -> String {
    glib::format_size(bytes)
        .to_string()
        .replace(".0\u{a0}", "\u{a0}")
}

// ---------------------------------------------------------------------------------------------------------------------
// Asking first

/// A question in a window of its own: nothing happens unless `go` is pressed. However the window goes without that
/// (Cancel, Escape, the close button), `cancelled` is called, so the caller can let its button be pressed again.
fn confirm(
    parent: Option<gtk::Window>,
    title: &str,
    body: &str,
    ok: &str,
    class: &str,
    go: impl FnOnce() + 'static,
    cancelled: impl FnOnce() + 'static,
) {
    let window = gtk::Window::builder()
        .title(title)
        .modal(true)
        .resizable(false)
        .default_width(420)
        .build();
    window.set_transient_for(parent.as_ref());
    window.set_application(
        parent
            .as_ref()
            .and_then(|parent| parent.application())
            .as_ref(),
    );
    window.add_css_class("settings");
    window.add_css_class("dialog");
    let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
    column.add_css_class("page");
    let heading = gtk::Label::builder().label(title).xalign(0.0).build();
    heading.add_css_class("title");
    column.append(&heading);
    let text = ui::note(body);
    text.set_wrap(true);
    column.append(&text);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    buttons.append(&ui::button("Cancel", {
        let window = window.downgrade();
        move |_| {
            if let Some(window) = window.upgrade() {
                window.close();
            }
        }
    }));
    let go = Rc::new(Cell::new(Some(go)));
    let cancelled = Cell::new(Some(cancelled));
    window.connect_close_request({
        let go = go.clone();
        move |_| {
            // Closed with `go` still waiting: it was not confirmed.
            if go.take().is_some()
                && let Some(cancelled) = cancelled.take()
            {
                cancelled();
            }
            glib::Propagation::Proceed
        }
    });
    let confirm = ui::button(ok, {
        let window = window.downgrade();
        move |_| {
            // Taken before the window closes, so closing it is not a cancel.
            let go = go.take();
            if let Some(window) = window.upgrade() {
                window.close();
            }
            if let Some(go) = go {
                go();
            }
        }
    });
    confirm.add_css_class(class);
    buttons.append(&confirm);
    column.append(&buttons);
    window.set_child(Some(&column));
    window.present();
}

fn window_of(button: &gtk::Button) -> Option<gtk::Window> {
    button.root().and_downcast::<gtk::Window>()
}

type Report = Rc<dyn Fn(Result<String, String>)>;

// ---------------------------------------------------------------------------------------------------------------------
// The Trash

/// The Trash's size beside its button, which is on only when there is something to empty.
fn show_trash_size(label: &gtk::Label, button: &gtk::Button, bytes: u64) {
    if bytes > 0 {
        label.set_label(&size(bytes));
        button.set_sensitive(true);
    } else {
        label.set_label("Empty");
        button.set_sensitive(false);
    }
}

/// How much the trashed items take, folders summed.
fn trash_size_of(items: &[Trashed]) -> u64 {
    items.iter().map(|item| folder_size(&item.path)).sum()
}

/// The Trash, every disk's: ask, then delete each item for good, off the main thread, and say how it went.
fn empty_trash_flow(
    button: &gtk::Button,
    size_label: &gtk::Label,
    report: &Report,
    emptying: &Rc<Cell<bool>>,
) {
    button.set_sensitive(false);
    emptying.set(true);
    let (button, size_label, report, emptying) = (
        button.clone(),
        size_label.clone(),
        report.clone(),
        emptying.clone(),
    );
    let reopen = {
        let (button, emptying) = (button.clone(), emptying.clone());
        move || {
            emptying.set(false);
            button.set_sensitive(true);
        }
    };
    confirm(
        window_of(&button),
        "Empty the Trash?",
        "Everything in the Trash, here and on connected drives, is deleted for good. It can't be put back.",
        "Empty Trash",
        "danger",
        move || {
            glib::spawn_future_local(async move {
                let done = gio::spawn_blocking(|| {
                    let (removed, failures) = empty_trash(&files::trashed(&[]));
                    (removed, failures, trash_size_of(&files::trashed(&[])))
                })
                .await;
                match done {
                    Ok((removed, failures, left)) => {
                        report(emptied(removed, &failures));
                        show_trash_size(&size_label, &button, left);
                    }
                    Err(_) => {
                        report(Err("Emptying the Trash stopped".to_owned()));
                        button.set_sensitive(true);
                    }
                }
                emptying.set(false);
            });
        },
        reopen,
    );
}

/// Deletes each item for good. Returns how many went, and each one that didn't with why; those keep their
/// `.trashinfo`, so they still show in the Trash and can be put back.
fn empty_trash(items: &[Trashed]) -> (usize, Vec<(PathBuf, String)>) {
    let mut removed = 0;
    let mut failures = Vec::new();
    for item in items {
        match files::delete(item) {
            Ok(()) => removed += 1,
            Err(error) => failures.push((item.path.clone(), error.to_string())),
        }
    }
    (removed, failures)
}

/// What emptying did, for the page's notes.
fn emptied(removed: usize, failures: &[(PathBuf, String)]) -> Result<String, String> {
    match failures {
        [] if removed == 0 => Ok("The Trash was already empty.".to_owned()),
        [] => Ok(format!("Deleted {} from the Trash.", plural(removed))),
        [(path, error), ..] => {
            let name = path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy();
            let others = match failures.len() - 1 {
                0 => String::new(),
                n => format!(" ({} more couldn't be deleted either)", plural(n)),
            };
            Err(format!(
                "Deleted {} from the Trash. {} couldn't be deleted: {error}{others}. {} still in the Trash.",
                plural(removed),
                name,
                if failures.len() == 1 {
                    "It is"
                } else {
                    "They are"
                },
            ))
        }
    }
}

/// The cache: work out what would go, ask, then clear it.
fn clear_cache_flow(button: &gtk::Button, home: &Path, size_label: &gtk::Label, report: &Report) {
    button.set_sensitive(false);
    let (button, home, size_label, report) = (
        button.clone(),
        home.to_owned(),
        size_label.clone(),
        report.clone(),
    );
    glib::spawn_future_local(async move {
        let looked = {
            let home = home.clone();
            gio::spawn_blocking(move || cache_plan(&home)).await
        };
        let plan = looked.unwrap_or_else(|_| Err("Looking at ~/.cache stopped".to_owned()));
        let plan = match plan {
            Ok(plan) if plan.removable() == 0 => {
                report(Ok("There is nothing in ~/.cache to clear.".to_owned()));
                button.set_sensitive(true);
                return;
            }
            Ok(plan) => plan,
            Err(error) => {
                report(Err(error));
                button.set_sensitive(true);
                return;
            }
        };
        let body = plan.describe();
        let window = window_of(&button);
        let reopen = {
            let button = button.clone();
            move || button.set_sensitive(true)
        };
        confirm(
            window,
            "Clear the cache?",
            &body,
            "Clear",
            "suggested",
            {
                let button = button.clone();
                move || {
                    glib::spawn_future_local(async move {
                        let home_for_size = home.clone();
                        let cleared = gio::spawn_blocking(move || {
                            let cleared = clear_cache(&home, &plan);
                            (cleared, folder_size(&home_for_size.join(".cache")))
                        })
                        .await;
                        match cleared {
                            Ok((cleared, left)) => {
                                size_label.set_label(&size(left));
                                report(cleared.map(|done| done.describe()));
                            }
                            Err(_) => report(Err("Clearing ~/.cache stopped".to_owned())),
                        }
                        button.set_sensitive(true);
                    });
                }
            },
            reopen,
        );
        // The button stays off while the question is up and while the work runs: it comes back on cancel and when the
        // work is over, so two runs can never overlap.
    });
}

/// The cleaner: its dry run first, then its real run once that is confirmed. The real run plans again for itself, from
/// the disk as it is then, so the dialog says what the cleaner is about to do and about how much, not an exact list.
fn free_up_flow(button: &gtk::Button, program: &'static str, report: &Report) {
    button.set_sensitive(false);
    let (button, report) = (button.clone(), report.clone());
    glib::spawn_future_local(async move {
        let looked = gio::spawn_blocking(move || {
            let dry = run_reclaim(program, false);
            // The names are for the dialog only; without them it still says how much.
            let auto = list_auto(program).unwrap_or_default();
            (dry, auto)
        })
        .await;
        let (dry, auto) = match looked {
            Ok(looked) => looked,
            Err(_) => (Err("The cleaner stopped".to_owned()), Vec::new()),
        };
        let summary = match dry {
            Ok(summary) if summary.items == 0 => {
                report(Ok("The cleaner found nothing to free up.".to_owned()));
                button.set_sensitive(true);
                return;
            }
            Ok(summary) => summary,
            Err(error) => {
                report(Err(error));
                button.set_sensitive(true);
                return;
            }
        };
        let body = free_up_question(&summary, &auto);
        let window = window_of(&button);
        let reopen = {
            let button = button.clone();
            move || button.set_sensitive(true)
        };
        confirm(
            window,
            "Free up space?",
            &body,
            "Free up",
            "suggested",
            {
                let button = button.clone();
                move || {
                    glib::spawn_future_local(async move {
                        let applied = gio::spawn_blocking(move || run_reclaim(program, true)).await;
                        let applied =
                            applied.unwrap_or_else(|_| Err("The cleaner stopped".to_owned()));
                        report(applied.and_then(|done| {
                            if done.applied {
                                Ok(format!(
                                    "Freed {} by removing {}.",
                                    done.size,
                                    plural(done.items)
                                ))
                            } else {
                                Err(format!(
                                    "Nothing was removed: {}",
                                    done.held
                                        .unwrap_or_else(|| "the cleaner held back".to_owned())
                                ))
                            }
                        }));
                        button.set_sensitive(true);
                    });
                }
            },
            reopen,
        );
    });
}

/// What the dialog says. The numbers are from the dry run, and the real run looks again, so they are "about".
fn free_up_question(summary: &Summary, auto: &[Listed]) -> String {
    const SHOWN: usize = 5;
    let mut text = format!(
        "The cleaner will remove what its automatic rules allow at the moment you press Free up: about {} in {} now. \
         These are the same things its timer may remove, never your documents, keys or git repositories, and it keeps a log in ~/.local/state/autark/reclaim.log.",
        summary.size,
        plural(summary.items)
    );
    if !auto.is_empty() {
        text.push_str("\n\nFor example:");
        for item in auto.iter().take(SHOWN) {
            text.push_str(&format!("\n• {} ({})", item.label, item.size));
        }
        if auto.len() > SHOWN {
            text.push_str(&format!("\n• and {} more", auto.len() - SHOWN));
        }
    }
    text
}

fn plural(items: usize) -> String {
    if items == 1 {
        "1 item".to_owned()
    } else {
        format!("{items} items")
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// The cache

/// What is in `~/.cache`, one entry of its top level at a time, as looked at for the question.
struct CacheEntry {
    name: OsString,
    bytes: u64,
    dev: u64,
    ino: u64,
    /// Why this one will be left alone (it holds keys or a repository, or sits on another file system).
    keep: Option<String>,
}

struct CachePlan {
    entries: Vec<CacheEntry>,
}

impl CachePlan {
    fn removable(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.keep.is_none())
            .count()
    }

    fn bytes(&self) -> u64 {
        self.entries
            .iter()
            .filter(|entry| entry.keep.is_none())
            .map(|entry| entry.bytes)
            .sum()
    }

    fn describe(&self) -> String {
        let mut text = format!(
            "{} in {} in ~/.cache will be deleted. Apps fetch again what they need, and may be slower the first time they start.",
            size(self.bytes()),
            plural(self.removable())
        );
        let kept = self.entries.len() - self.removable();
        if kept > 0 {
            text.push_str(&format!(" {} will be left alone.", plural(kept)));
        }
        text
    }
}

struct Cleared {
    freed: u64,
    removed: usize,
    left: usize,
}

impl Cleared {
    fn describe(&self) -> String {
        let mut text = format!(
            "Cleared {} from ~/.cache ({}).",
            size(self.freed),
            plural(self.removed)
        );
        if self.left > 0 {
            text.push_str(&format!(
                " {} could not be removed and was left alone.",
                plural(self.left)
            ));
        }
        text
    }
}

fn euid() -> u32 {
    // SAFETY: `geteuid` takes nothing, cannot fail and touches no memory.
    unsafe { libc::geteuid() }
}

/// `~/.cache` as the cleaner would see it: the home must be sane (not root's, not `/`, ours), and the cache must be
/// inside it. `None` if there is no cache.
fn cache_root(home: &Path) -> Result<Option<(PathBuf, Root)>, String> {
    let env =
        Env::for_home(home, euid()).map_err(|error| format!("Not touching ~/.cache: {error}"))?;
    let cache = match std::fs::canonicalize(env.home.join(".cache")) {
        Ok(cache) => cache,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("~/.cache: {error}")),
    };
    if let Some(reason) = env.refuse(&cache) {
        return Err(format!("Not touching ~/.cache: {reason}."));
    }
    let root = Root::open(&cache).map_err(|error| format!("~/.cache: {error}"))?;
    Ok(Some((cache, root)))
}

/// The dry run: what is in the cache, and what would stay. Deletes nothing.
fn cache_plan(home: &Path) -> Result<CachePlan, String> {
    let Some((_, root)) = cache_root(home)? else {
        return Ok(CachePlan {
            entries: Vec::new(),
        });
    };
    let children = root
        .children()
        .map_err(|error| format!("~/.cache: {error}"))?;
    let entries = children
        .into_iter()
        .map(|child| {
            let (bytes, keep) = if child.kind == Kind::Dir {
                match root.scan(&child.name) {
                    Ok(scan) => (scan.bytes, scan.forbidden),
                    Err(error) => (child.bytes, Some(error.to_string())),
                }
            } else {
                (child.bytes, None)
            };
            CacheEntry {
                name: child.name,
                bytes,
                dev: child.dev,
                ino: child.ino,
                keep,
            }
        })
        .collect();
    Ok(CachePlan { entries })
}

/// Deletes what the dry run listed, each entry only if it is still the one that was listed.
fn clear_cache(home: &Path, plan: &CachePlan) -> Result<Cleared, String> {
    let Some((_, root)) = cache_root(home)? else {
        return Ok(Cleared {
            freed: 0,
            removed: 0,
            left: 0,
        });
    };
    let mut done = Cleared {
        freed: 0,
        removed: 0,
        left: 0,
    };
    for entry in plan.entries.iter().filter(|entry| entry.keep.is_none()) {
        match root.remove(&entry.name, Some((entry.dev, entry.ino))) {
            Ok(freed) => {
                done.freed += freed;
                done.removed += 1;
            }
            Err(error) => {
                eprintln!(
                    "settings: clearing {}: {error}",
                    entry.name.to_string_lossy()
                );
                done.left += 1;
            }
        }
    }
    Ok(done)
}

// ---------------------------------------------------------------------------------------------------------------------
// The cleaner

const RECLAIM: &str = "autark-reclaim";

/// The line `autark-reclaim --auto` ends with: `would free 1.2 GiB in 5 items`, or `freed ...` when it deleted.
#[derive(Debug, PartialEq, Eq)]
struct Summary {
    applied: bool,
    size: String,
    items: usize,
    /// Why a real run stayed a dry run, from its stderr.
    held: Option<String>,
}

fn parse_summary(stdout: &str) -> Option<Summary> {
    stdout.lines().rev().find_map(|line| {
        let line = line
            .trim()
            .strip_prefix("autark-reclaim: ")
            .unwrap_or(line.trim());
        let (applied, rest) = match line.strip_prefix("would free ") {
            Some(rest) => (false, rest),
            None => (true, line.strip_prefix("freed ")?),
        };
        let (size, count) = rest.rsplit_once(" in ")?;
        let items = count.strip_suffix(" items")?.parse().ok()?;
        Some(Summary {
            applied,
            size: size.to_owned(),
            items,
            held: None,
        })
    })
}

/// One thing the cleaner could remove, from `--list`.
#[derive(Debug, PartialEq, Eq)]
struct Listed {
    size: String,
    label: String,
}

/// The AUTO lines of `autark-reclaim --list` (`auto<TAB>size<TAB>id<TAB>label`); the ASK ones need a confirm each, in the
/// cleaner's own picker, and are not part of this.
fn parse_list(stdout: &str) -> Vec<Listed> {
    stdout
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(4, '\t');
            let (tier, size, _id, label) =
                (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
            (tier == "auto").then(|| Listed {
                size: size.to_owned(),
                label: label.to_owned(),
            })
        })
        .collect()
}

fn list_auto(program: &str) -> Option<Vec<Listed>> {
    let output = Command::new(program).arg("--list").output().ok()?;
    output
        .status
        .success()
        .then(|| parse_list(&String::from_utf8_lossy(&output.stdout)))
}

/// Runs the cleaner's AUTO tier: a dry run, which only logs and says what it would free, or with `apply` the real one.
fn run_reclaim(program: &str, apply: bool) -> Result<Summary, String> {
    let mut command = Command::new(program);
    command.arg("--auto");
    if apply {
        command.arg("--apply");
    }
    let output = command.output().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            "The cleaner (autark-reclaim) isn't installed.".to_owned()
        } else {
            format!("Starting the cleaner: {error}")
        }
    })?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    // The last line: the cleaner says what held a real run back after the problems it found (one line each).
    let note = stderr
        .lines()
        .map(|line| {
            line.trim()
                .strip_prefix("autark-reclaim: ")
                .unwrap_or(line.trim())
        })
        .rfind(|line| !line.is_empty())
        .map(str::to_owned);
    if !output.status.success() {
        return Err(format!(
            "The cleaner failed: {}",
            note.unwrap_or_else(|| output.status.to_string())
        ));
    }
    let mut summary = parse_summary(&String::from_utf8_lossy(&output.stdout))
        .ok_or_else(|| "The cleaner said something this version doesn't understand.".to_owned())?;
    summary.held = note;
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_whole_size_is_said_without_its_empty_tenth() {
        assert_eq!(size(96_000_000_000), "96\u{a0}GB");
        assert_eq!(size(1_400_000_000), "1.4\u{a0}GB");
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn the_picture_names_the_parts_of_the_disk_once_the_home_folder_is_looked_at() {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
        assert!(
            home.starts_with("/tmp"),
            "run in a throwaway HOME, not {}",
            home.display()
        );
        write(&home.join("Videos/a"), 4096);
        write(&home.join(".cache/thumbnails/b"), 4096);
        gtk::init().expect("a display");
        let page = build();
        let window = gtk::Window::new();
        window.set_default_size(700, 900);
        window.set_child(Some(&page));
        window.present();
        crate::ui::tests::settle(1500);
        let title = super::super::system::find(&page, "storage:free")
            .and_downcast::<gtk::Label>()
            .expect("what is free");
        assert!(title.label().ends_with(" free"), "{}", title.label());
        for part in ["Videos", "Caches"] {
            let name = format!("storage:part:{part}");
            assert!(
                super::super::system::find(&page, &name).is_some(),
                "no {part} part"
            );
        }
        window.close();
    }

    #[test]
    fn disks_come_from_the_mount_table_whole_names_and_all() {
        let table = "\
22 1 0:21 / /proc rw - proc proc rw
29 1 259:2 / / rw,relatime - ext4 /dev/nvme0n1p2 rw
30 29 259:2 /home /home rw - ext4 /dev/nvme0n1p2 rw
31 29 0:30 / /tmp rw - tmpfs tmpfs rw
40 29 8:17 / /run/media/tan/My\\040Stick rw,nosuid shared:5 - vfat /dev/sdb1 rw
41 29 0:50 / /mnt/share rw - nfs4 server:/share rw
";
        assert_eq!(
            mounted(table),
            [
                ("/".to_owned(), "ext4".to_owned()),
                ("/run/media/tan/My Stick".to_owned(), "vfat".to_owned()),
                ("/mnt/share".to_owned(), "nfs4".to_owned()),
            ]
        );
        assert_eq!(unescape("a\\134b\\011c\\9"), "a\\b\tc\\9");
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!(
                "autark-settings-storage-{name}-{}",
                std::process::id()
            ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: &Path, bytes: usize) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, vec![b'x'; bytes]).unwrap();
    }

    /// A trashed item, made the way Files trashes: moved into the given Trash with its `.trashinfo`.
    fn trashed_file(trash: &Path, name: &str) -> PathBuf {
        let path = trash.join("files").join(name);
        write(&path, 100);
        let info = trash.join("info").join(format!("{name}.trashinfo"));
        std::fs::create_dir_all(info.parent().unwrap()).unwrap();
        std::fs::write(
            &info,
            format!("[Trash Info]\nPath=/somewhere/{name}\nDeletionDate=2026-12-21T10:00:00\n"),
        )
        .unwrap();
        path
    }

    #[test]
    fn emptying_deletes_every_disks_trash_and_keeps_the_record_of_what_could_not_go() {
        if euid() == 0 {
            // Root deletes from read-only folders too: nothing would fail.
            return;
        }
        let dir = temp("trash");
        let home_trash = dir.join("home/.local/share/Trash");
        let drive = dir.join("drive");
        let drive_trash = drive.join(format!(".Trash-{}", euid()));
        let stuck = trashed_file(&home_trash, "stuck.txt");
        let gone = trashed_file(&drive_trash, "photo.jpg");
        let also_gone = trashed_file(&drive_trash, "folder");
        std::fs::remove_file(&also_gone).unwrap();
        write(&also_gone.join("inside"), 10);
        // The home Trash's files folder can't be written to: its item can't be deleted.
        let home_files = home_trash.join("files");
        std::fs::set_permissions(&home_files, std::fs::Permissions::from_mode(0o555)).unwrap();

        let items = files::trashed_in(&home_trash, std::slice::from_ref(&drive));
        assert_eq!(items.len(), 3);
        assert!(trash_size_of(&items) >= 210);
        let (removed, failures) = empty_trash(&items);
        std::fs::set_permissions(&home_files, std::fs::Permissions::from_mode(0o755)).unwrap();

        assert_eq!(removed, 2);
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].0, stuck);
        assert!(!gone.exists() && !also_gone.exists());
        // What couldn't go is still in the Trash, record and all, so it still shows and can be put back.
        let left = files::trashed_in(&home_trash, std::slice::from_ref(&drive));
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].path, stuck);

        let said = emptied(removed, &failures).unwrap_err();
        assert!(said.contains("Deleted 2 items") && said.contains("stuck.txt couldn't be deleted"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn emptying_says_how_many_went_and_the_first_problem() {
        assert_eq!(
            emptied(0, &[]),
            Ok("The Trash was already empty.".to_owned())
        );
        assert_eq!(
            emptied(1, &[]),
            Ok("Deleted 1 item from the Trash.".to_owned())
        );
        let failures = vec![
            (PathBuf::from("/t/files/a"), "Permission denied".to_owned()),
            (PathBuf::from("/t/files/b"), "Busy".to_owned()),
            (PathBuf::from("/t/files/c"), "Busy".to_owned()),
        ];
        let said = emptied(4, &failures).unwrap_err();
        assert!(said.starts_with(
            "Deleted 4 items from the Trash. a couldn't be deleted: Permission denied"
        ));
        assert!(
            said.contains("(2 items more couldn't be deleted either)")
                && said.contains("They are still")
        );
    }

    #[test]
    fn the_cleaners_last_line_is_read() {
        assert_eq!(
            parse_summary("autark-reclaim: would free 1.5 GiB in 3 items\n"),
            Some(Summary {
                applied: false,
                size: "1.5 GiB".into(),
                items: 3,
                held: None
            })
        );
        let done = parse_summary("noise\nautark-reclaim: freed 12 MiB in 1 items\n").unwrap();
        assert!(done.applied && done.size == "12 MiB" && done.items == 1);
        assert_eq!(parse_summary("autark-reclaim: something else\n"), None);
        assert_eq!(parse_summary(""), None);
    }

    #[test]
    fn only_the_automatic_items_are_listed_for_the_dialog() {
        let listed = parse_list(
            "auto\t1.2 GB\tcargo-registry-cache\tCargo's downloaded crates\nask\t4.0 GB\tdownloads\tDownloads\nauto\t35.0 MB\tthumbnails\tThumbnails\nnot a line\n",
        );
        assert_eq!(
            listed,
            [
                Listed {
                    size: "1.2 GB".into(),
                    label: "Cargo's downloaded crates".into()
                },
                Listed {
                    size: "35.0 MB".into(),
                    label: "Thumbnails".into()
                },
            ]
        );
        let summary = Summary {
            applied: false,
            size: "1.2 GB".into(),
            items: 2,
            held: None,
        };
        let text = free_up_question(&summary, &listed);
        assert!(
            text.contains("about 1.2 GB in 2 items")
                && text.contains("at the moment you press Free up")
        );
        assert!(text.contains("• Thumbnails (35.0 MB)") && !text.contains("Downloads"));
        let many: Vec<Listed> = (0..8)
            .map(|n| Listed {
                size: "1 kB".into(),
                label: format!("item {n}"),
            })
            .collect();
        let text = free_up_question(&summary, &many);
        assert!(text.contains("item 4") && !text.contains("item 5") && text.contains("and 3 more"));
        assert!(!free_up_question(&summary, &[]).contains("For example"));
    }

    /// [`run_reclaim`] on a script just written: a program another test starts meanwhile can still hold the file open
    /// for writing, and Linux won't run it until it lets go.
    fn reclaim(program: &str, apply: bool) -> Result<Summary, String> {
        loop {
            match run_reclaim(program, apply) {
                Err(error) if error.contains("Text file busy") => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                result => return result,
            }
        }
    }

    #[test]
    fn a_real_run_that_was_held_back_says_why_in_the_last_line() {
        let dir = temp("held");
        let script = dir.join("held-reclaim");
        std::fs::write(
            &script,
            "#!/bin/sh\necho 'autark-reclaim: 00-autark.toml: a problem' >&2\necho 'autark-reclaim: not deleting anything: a contract has a problem' >&2\necho 'autark-reclaim: would free 1.0 GB in 2 items'\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let held = reclaim(script.to_str().unwrap(), true).unwrap();
        assert!(!held.applied);
        assert_eq!(
            held.held.as_deref(),
            Some("not deleting anything: a contract has a problem")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_dry_run_deletes_nothing_and_the_clear_deletes_what_it_listed_in_the_temp_home_only() {
        let home = temp("cache");
        let cache = home.join(".cache");
        write(&cache.join("thumbnails/a.png"), 4000);
        write(&cache.join("mozilla/b"), 4000);
        write(&cache.join("loose"), 100);
        // Something that must never go, in a folder that would otherwise: it stays, and so does the folder.
        write(&cache.join("tool/keyrings/login"), 10);
        // Beside the cache, in the same home: not ours to touch.
        write(&home.join("Documents/thesis.odt"), 500);
        write(&home.join(".local/share/Trash/files/old"), 500);

        let plan = cache_plan(&home).unwrap();
        assert_eq!(plan.entries.len(), 4);
        assert_eq!(plan.removable(), 3);
        assert!(plan.bytes() >= 8000);
        assert!(
            plan.describe().contains("3 items")
                && plan.describe().contains("1 item will be left alone")
        );
        // Looking deleted nothing.
        assert!(
            cache.join("thumbnails/a.png").exists() && cache.join("tool/keyrings/login").exists()
        );

        let done = clear_cache(&home, &plan).unwrap();
        assert_eq!((done.removed, done.left), (3, 0));
        assert!(
            !cache.join("thumbnails").exists()
                && !cache.join("mozilla").exists()
                && !cache.join("loose").exists()
        );
        assert!(cache.join("tool/keyrings/login").exists());
        assert!(home.join("Documents/thesis.odt").exists());
        assert!(home.join(".local/share/Trash/files/old").exists());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn an_entry_swapped_after_the_question_is_not_deleted() {
        let home = temp("swapped");
        let cache = home.join(".cache");
        write(&cache.join("a/x"), 10);
        let plan = cache_plan(&home).unwrap();
        // The listed folder is replaced by another with the same name before "Clear" is pressed.
        // (Moved aside, not deleted, so the new one cannot be handed the old one's inode number.)
        std::fs::rename(cache.join("a"), cache.join("a.old")).unwrap();
        write(&cache.join("a/precious"), 10);
        let done = clear_cache(&home, &plan).unwrap();
        assert_eq!((done.removed, done.left), (0, 1));
        assert!(cache.join("a/precious").exists());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_link_for_a_cache_is_followed_to_a_place_inside_home_only() {
        let home = temp("linked");
        write(&home.join("elsewhere/x"), 10);
        std::os::unix::fs::symlink(home.join("elsewhere"), home.join(".cache")).unwrap();
        // Inside the home and not one of the owner's folders: the cache is what the link points at.
        assert_eq!(cache_plan(&home).unwrap().removable(), 1);
        // Pointing at the owner's Documents: refused.
        std::fs::remove_file(home.join(".cache")).unwrap();
        write(&home.join("Documents/thesis.odt"), 10);
        std::os::unix::fs::symlink(home.join("Documents"), home.join(".cache")).unwrap();
        assert!(cache_plan(&home).is_err());
        assert!(home.join("Documents/thesis.odt").exists());
        // No cache at all is nothing to clear, not an error.
        std::fs::remove_file(home.join(".cache")).unwrap();
        assert_eq!(cache_plan(&home).unwrap().removable(), 0);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn the_cleaner_is_asked_for_a_dry_run_first_and_for_deleting_only_when_told() {
        let dir = temp("fake");
        let log = dir.join("calls");
        let script = dir.join("fake-reclaim");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\necho \"$*\" >> {}\ncase \"$*\" in\n*--apply*) echo 'autark-reclaim: freed 2.0 GiB in 4 items';;\n*) echo 'autark-reclaim: would free 2.0 GiB in 4 items';;\nesac\n",
                log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let program = script.to_str().unwrap();
        let dry = reclaim(program, false).unwrap();
        assert!(!dry.applied && dry.items == 4);
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "--auto\n");
        let real = reclaim(program, true).unwrap();
        assert!(real.applied && real.size == "2.0 GiB");
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "--auto\n--auto --apply\n"
        );
        assert!(
            run_reclaim("/nonexistent/autark-reclaim", false)
                .unwrap_err()
                .contains("isn't installed")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
