//! Thumbnails in the shared freedesktop cache (`~/.cache/thumbnails/large`), so other apps reuse
//! ours and we reuse theirs. Images are decoded here; PDFs, videos and anything else an installed
//! `.thumbnailer` entry covers go through that program. All of it is made off the main thread, at
//! most `RUNNING` at a time, only for items still on screen (a request whose icon has gone away is
//! dropped before it starts), and never for a FIFO, socket or device. What cannot be made is
//! remembered in `thumbnails/fail/`, so it is not tried again until the file changes.
//!
//! What a folder's icon shows inside it (a "peek") is read the same way: off the main thread, only for a folder on
//! screen, a bounded number of its entries, and from the cache alone, so none of its files is opened.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

use gtk::cairo::{Format, ImageSurface};
use gtk::gdk_pixbuf::{Pixbuf, PixbufLoader};
use gtk::prelude::*;
use gtk::{gio, glib};

use crate::entry::{Entry, natural};

/// Larger files aren't worth decoding for a thumbnail.
const MAX_BYTES: u64 = 64 * 1024 * 1024;
const SIZE: i32 = 256;
/// An image with more pixels than this is refused, whatever its file size: the decoder never builds it.
const MAX_PIXELS: i64 = 50_000_000;
/// A thumbnail in the cache is at most this many bytes (the spec's largest is 256 px).
const MAX_CACHED: u64 = 4 * 1024 * 1024;
/// How many thumbnails are kept in memory.
const KEPT: usize = 400;
/// `O_NONBLOCK` on Linux: opening a FIFO for reading then doesn't wait for a writer.
const O_NONBLOCK: i32 = 0o4000;
/// How many thumbnails are made at once.
const RUNNING: usize = 2;
/// How many requests wait. A view binds some items beyond what is on screen, and these wait for it to scroll to
/// them; the oldest go if there are more than this.
const WAITING: usize = 2048;
/// After a request, how long before the work is looked at again once the view has laid its items out.
const SETTLE: Duration = Duration::from_millis(120);
/// A thumbnailer program gets this long.
const THUMBNAILER_TIME: Duration = Duration::from_secs(15);

/// Whether the icon that asked wants its thumbnail made now.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Want {
    /// The icon has gone: the item was unbound or the view closed.
    Gone,
    /// Bound, but not on screen yet: wait for the view to scroll to it.
    Later,
    /// On screen.
    Now,
}

/// One of the things a folder shows inside it.
#[derive(Clone)]
pub enum Peek {
    /// Anything with no picture at hand: a drawn page.
    Page,
    /// Its thumbnail from the cache.
    Picture(ImageSurface),
}

/// How many things a folder shows inside it.
const PEEKS: usize = 3;
/// How many of a folder's entries are looked at to choose them, however many it has.
const PEEK_SCAN: usize = 64;
/// The long side a peek's picture is kept at: they are drawn small.
const PEEK_SIDE: i32 = 96;
/// How many folders' peeks are kept in memory.
const PEEKED: usize = 200;

/// The names a folder shows: the first `PEEKS` by name among the first `PEEK_SCAN` it lists, hidden ones left out.
fn first_names(names: impl Iterator<Item = OsString>) -> Vec<OsString> {
    let mut names: Vec<OsString> = names
        .take(PEEK_SCAN)
        .filter(|name| !name.as_encoded_bytes().starts_with(b"."))
        .collect();
    names.sort_by(|a, b| natural(&a.to_string_lossy(), &b.to_string_lossy()));
    names.truncate(PEEKS);
    names
}

/// What was found in a folder: a picture or none for each thing it shows.
struct Found {
    pictures: Vec<Option<Rendered>>,
    /// Whether looking again could not find more: no file is still to get its thumbnail.
    complete: bool,
}

/// Looks into `folder`, unless it is a link. Only names are read from it, and for a regular file its thumbnail from
/// the cache under `cache`: the file itself, and anything that is not a regular file, is never opened.
fn look_inside(folder: &Path, cache: &Path) -> Found {
    let mut found = Found {
        pictures: Vec::new(),
        complete: true,
    };
    if !folder.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
        return found;
    }
    let Ok(listing) = std::fs::read_dir(folder) else {
        return found;
    };
    for name in first_names(listing.flatten().map(|file| file.file_name())) {
        let path = folder.join(name);
        let file = path.symlink_metadata().ok().filter(|meta| meta.is_file());
        let picture = file.and_then(|meta| {
            let name = cache_name(gio::File::for_path(&path).uri().as_str())?;
            let mtime = seconds(meta.modified().ok()).to_string();
            let cached = cached_thumbnail(cache, &name, &mtime);
            if cached.is_none() && may_get_one(&path) && !failed_before(cache, &name, &mtime) {
                found.complete = false;
            }
            small(&cached?)
        });
        found.pictures.push(picture);
    }
    found
}

/// Whether the file is of a kind that gets a thumbnail once it has been on screen, going by its name.
fn may_get_one(path: &Path) -> bool {
    let (kind, _) = gio::content_type_guess(Some(path), None);
    kind.starts_with("image/") || kind.starts_with("video/") || kind == "application/pdf"
}

/// A cached thumbnail at the size a peek is kept at.
fn small(pixbuf: &Pixbuf) -> Option<Rendered> {
    let longest = pixbuf.width().max(pixbuf.height());
    if longest <= PEEK_SIDE {
        return Rendered::of(pixbuf);
    }
    let scaled = |length: i32| (length * PEEK_SIDE / longest).max(1);
    let small = pixbuf.scale_simple(
        scaled(pixbuf.width()),
        scaled(pixbuf.height()),
        gtk::gdk_pixbuf::InterpType::Bilinear,
    )?;
    Rendered::of(&small)
}

/// A folder's peeks as they are kept, and whether looking again could not find more.
type Peeked = (Rc<[Peek]>, bool);

/// What a job hands to the icons waiting for it.
#[derive(Clone)]
enum Made {
    Thumbnail(ImageSurface),
    /// A folder's peeks, and whether looking again could not find more.
    Peeks(Rc<[Peek]>, bool),
}

type Waiting = Vec<(Box<dyn Fn() -> Want>, Box<dyn FnOnce(Made)>)>;

/// What is held in memory, each with the file time it was made for, the least recently used going first when there
/// are more than `cap`.
struct Lru<T> {
    held: HashMap<PathBuf, (Option<SystemTime>, T)>,
    /// Least recently used first.
    order: VecDeque<PathBuf>,
    cap: usize,
}

impl<T: Clone> Lru<T> {
    fn new(cap: usize) -> Self {
        Self {
            held: HashMap::new(),
            order: VecDeque::new(),
            cap,
        }
    }

    /// What is held for `path` if it was made for this file time, now the most recently used.
    fn get(&mut self, path: &Path, modified: Option<SystemTime>) -> Option<T> {
        let (made_for, value) = self.held.get(path)?;
        if *made_for != modified {
            return None;
        }
        let value = value.clone();
        self.order.retain(|held| held != path);
        self.order.push_back(path.to_path_buf());
        Some(value)
    }

    fn insert(&mut self, path: PathBuf, modified: Option<SystemTime>, value: T) {
        self.order.retain(|held| *held != path);
        self.order.push_back(path.clone());
        self.held.insert(path, (modified, value));
        while self.order.len() > self.cap {
            if let Some(oldest) = self.order.pop_front() {
                self.held.remove(&oldest);
            }
        }
    }

    fn clear(&mut self) {
        self.held.clear();
        self.order.clear();
    }
}

/// What is waiting to be made.
struct Queue<T> {
    jobs: Vec<T>,
    cap: usize,
}

impl<T> Queue<T> {
    fn new(cap: usize) -> Self {
        Self {
            jobs: Vec::new(),
            cap,
        }
    }

    /// Adds a job; gives back the oldest one if that made the queue too long.
    fn push(&mut self, job: T) -> Option<T> {
        self.jobs.push(job);
        (self.jobs.len() > self.cap).then(|| self.jobs.remove(0))
    }

    /// The oldest job that is wanted now (the top of the view fills first), with the jobs nobody wants any more that
    /// were passed over. The ones that are wanted later stay.
    fn take(&mut self, want: impl Fn(&T) -> Want) -> (Option<T>, Vec<T>) {
        let mut gone = Vec::new();
        let mut now = None;
        let mut at = 0;
        while at < self.jobs.len() {
            match want(&self.jobs[at]) {
                Want::Gone => gone.push(self.jobs.remove(at)),
                Want::Now if now.is_none() => {
                    now = Some(self.jobs.remove(at));
                }
                _ => at += 1,
            }
        }
        (now, gone)
    }
}

struct Job {
    path: PathBuf,
    modified: Option<SystemTime>,
    what: What,
}

enum What {
    /// The thumbnail of a file of this content type.
    Thumbnail(String),
    /// What a folder shows inside it.
    Peek,
}

#[derive(Clone)]
pub struct Thumbnails {
    loaded: Rc<RefCell<Lru<ImageSurface>>>,
    peeked: Rc<RefCell<Lru<Peeked>>>,
    /// The user's cache folder, where peeks look for thumbnails.
    cache: Rc<PathBuf>,
    pending: Rc<RefCell<HashMap<PathBuf, Waiting>>>,
    queue: Rc<RefCell<Queue<Job>>>,
    running: Rc<Cell<usize>>,
    /// Whether a look at the queue is already planned for when the view has settled.
    settling: Rc<Cell<bool>>,
    /// Whether something has asked since that look was planned.
    unsettled: Rc<Cell<bool>>,
    /// Whether the memory monitor has been asked to tell us when memory runs low.
    watching: Rc<Cell<bool>>,
}

impl Default for Thumbnails {
    fn default() -> Self {
        Self {
            loaded: Rc::new(RefCell::new(Lru::new(KEPT))),
            peeked: Rc::new(RefCell::new(Lru::new(PEEKED))),
            cache: Rc::new(glib::user_cache_dir()),
            pending: Rc::default(),
            queue: Rc::new(RefCell::new(Queue::new(WAITING))),
            running: Rc::default(),
            settling: Rc::default(),
            unsettled: Rc::default(),
            watching: Rc::default(),
        }
    }
}

impl Thumbnails {
    /// Drops the in-memory cache whenever GLib's memory monitor (fed by low-memory-monitor) warns. Done on first use,
    /// from the main thread, once.
    fn watch_memory(&self) {
        if self.watching.replace(true) {
            return;
        }
        let loaded = Rc::downgrade(&self.loaded);
        let peeked = Rc::downgrade(&self.peeked);
        gio::MemoryMonitor::dup_default().connect_low_memory_warning(move |_, _| {
            if let Some(loaded) = loaded.upgrade() {
                forget(&loaded);
            }
            if let Some(peeked) = peeked.upgrade() {
                forget(&peeked);
            }
        });
    }

    /// Whether a thumbnail can be tried for the entry: an image, or a kind some installed thumbnailer covers; and
    /// not a folder, a FIFO or the like, nor too big.
    pub fn can_make(entry: &Entry) -> bool {
        worth_trying(
            entry.is_dir || entry.special,
            entry.size,
            entry.is_image(),
            || thumbnailer_for(&entry.content_type, thumbnailers()).is_some(),
        )
    }

    /// Whether a folder's icon can show what is inside it: a folder, and not a link to one.
    pub fn can_peek(entry: &Entry) -> bool {
        entry.is_dir && !entry.link && !entry.broken
    }

    /// Calls `ready` with what the folder shows inside it: at once if it has been looked into, and later once it has.
    /// The folder is only read while `want` says its icon is on screen. `ready` runs a second time when what was held
    /// may have been waiting for a thumbnail.
    pub fn peek(
        &self,
        entry: &Entry,
        want: impl Fn() -> Want + 'static,
        ready: impl Fn(Rc<[Peek]>) + 'static,
    ) {
        if !Self::can_peek(entry) {
            return;
        }
        self.watch_memory();
        let held = self.peeked.borrow_mut().get(&entry.path, entry.modified);
        if let Some((peeks, complete)) = held {
            ready(peeks);
            if complete {
                return;
            }
        }
        let ready = move |made| {
            if let Made::Peeks(peeks, _) = made {
                ready(peeks);
            }
        };
        self.wait_for(entry, What::Peek, Box::new(want), Box::new(ready));
    }

    /// Calls `ready` with the thumbnail, now if it's loaded, later if it has to be made, never if it can't be.
    /// `want` says whether the icon wants it made: it is asked before the work starts (only icons on screen get
    /// theirs made, the rest wait or are dropped) and again before `ready` would run.
    pub fn request(
        &self,
        entry: &Entry,
        want: impl Fn() -> Want + 'static,
        ready: impl FnOnce(ImageSurface) + 'static,
    ) {
        self.watch_memory();
        if !Self::can_make(entry) {
            return;
        }
        if let Some(surface) = self.loaded.borrow_mut().get(&entry.path, entry.modified) {
            ready(surface);
            return;
        }
        let ready = move |made| {
            if let Made::Thumbnail(surface) = made {
                ready(surface);
            }
        };
        let what = What::Thumbnail(entry.content_type.clone());
        self.wait_for(entry, what, Box::new(want), Box::new(ready));
    }

    /// Queues the work for the entry, or joins those already waiting for it.
    fn wait_for(
        &self,
        entry: &Entry,
        what: What,
        want: Box<dyn Fn() -> Want>,
        ready: Box<dyn FnOnce(Made)>,
    ) {
        let mut pending = self.pending.borrow_mut();
        if let Some(waiting) = pending.get_mut(&entry.path) {
            waiting.push((want, ready));
            drop(pending);
            self.settle();
            return;
        }
        pending.insert(entry.path.clone(), vec![(want, ready)]);
        drop(pending);
        let evicted = self.queue.borrow_mut().push(Job {
            path: entry.path.clone(),
            modified: entry.modified,
            what,
        });
        if let Some(job) = evicted {
            self.pending.borrow_mut().remove(&job.path);
        }
        // Not looked at here: the queue is gone through once for all that ask together.
        self.settle();
    }

    /// The view has not laid out an icon that has just asked, so it is not yet known to be on screen: looks at the
    /// queue again once it has, a full `SETTLE` after the last one asked.
    fn settle(&self) {
        self.unsettled.set(true);
        if self.settling.replace(true) {
            return;
        }
        let this = self.clone();
        glib::spawn_future_local(async move {
            while this.unsettled.replace(false) {
                glib::timeout_future(SETTLE).await;
                this.pump();
            }
            this.settling.set(false);
        });
    }

    /// Looks at the queue again: the view scrolled, so other icons may be on screen now.
    pub fn nudge(&self) {
        self.pump();
    }

    /// Starts jobs while there is room for them.
    fn pump(&self) {
        while self.running.get() < RUNNING {
            let (job, dropped) = {
                let pending = self.pending.borrow();
                let want = |job: &Job| {
                    let wants = pending
                        .get(&job.path)
                        .into_iter()
                        .flatten()
                        .map(|(want, _)| want());
                    wants.max_by_key(|want| *want as u8).unwrap_or(Want::Gone)
                };
                self.queue.borrow_mut().take(want)
            };
            for job in dropped {
                self.pending.borrow_mut().remove(&job.path);
            }
            let Some(job) = job else { return };
            self.running.set(self.running.get() + 1);
            let this = self.clone();
            glib::spawn_future_local(async move {
                let Job {
                    path,
                    modified,
                    what,
                } = job;
                let source = path.clone();
                let made = match what {
                    What::Thumbnail(content_type) => {
                        gio::spawn_blocking(move || make(&source, modified, &content_type))
                            .await
                            .ok()
                            .flatten()
                            .and_then(Rendered::into_surface)
                            .map(Made::Thumbnail)
                    }
                    What::Peek => {
                        let cache = this.cache.as_ref().clone();
                        gio::spawn_blocking(move || look_inside(&source, &cache))
                            .await
                            .ok()
                            .map(|found| {
                                let peeks = found.pictures.into_iter().map(|picture| {
                                    picture
                                        .and_then(Rendered::into_surface)
                                        .map_or(Peek::Page, Peek::Picture)
                                });
                                Made::Peeks(peeks.collect(), found.complete)
                            })
                    }
                };
                this.running.set(this.running.get() - 1);
                let waiting = this.pending.borrow_mut().remove(&path).unwrap_or_default();
                if let Some(made) = made {
                    this.hold(path, modified, &made);
                    for (want, ready) in waiting {
                        if want() != Want::Gone {
                            ready(made.clone());
                        }
                    }
                }
                this.pump();
            });
        }
    }

    /// Keeps what was made in memory. Without a file time there is no telling a new file from the old one: nothing is
    /// kept.
    fn hold(&self, path: PathBuf, modified: Option<SystemTime>, made: &Made) {
        if modified.is_none() {
            return;
        }
        match made {
            Made::Thumbnail(surface) => {
                self.loaded
                    .borrow_mut()
                    .insert(path, modified, surface.clone());
            }
            Made::Peeks(peeks, complete) => {
                let held = (peeks.clone(), *complete);
                self.peeked.borrow_mut().insert(path, modified, held);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn with_cache(cache: PathBuf) -> Self {
        Self {
            cache: Rc::new(cache),
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(crate) fn has_peeked(&self, folder: &Path) -> bool {
        self.peeked.borrow().held.contains_key(folder)
    }
}

/// Whether a thumbnail is worth trying: never for a folder, FIFO or the like; for a picture we decode ourselves, only up
/// to `MAX_BYTES` (it is read whole); for anything a thumbnailer covers, whatever its size, as the thumbnailer reads
/// only what it needs (a video is mostly bigger than any picture).
fn worth_trying(
    not_a_file: bool,
    size: u64,
    image: bool,
    thumbnailer: impl FnOnce() -> bool,
) -> bool {
    !not_a_file && ((image && size <= MAX_BYTES) || thumbnailer())
}

/// Forgets the thumbnails held in memory, for when memory runs low. The ones in the cache folder stay, so they come back
/// from disk when they are needed again; what is on screen keeps its own copy.
fn forget<T: Clone>(loaded: &RefCell<Lru<T>>) {
    loaded.borrow_mut().clear();
}

/// A thumbnail as bytes that can leave the thread it was made on: cairo's ARGB32 (premultiplied; on little-endian
/// machines the bytes are B, G, R, A), `width * 4` to a row.
struct Rendered {
    pixels: Vec<u8>,
    width: i32,
    height: i32,
}

impl Rendered {
    fn of(pixbuf: &Pixbuf) -> Option<Self> {
        let (width, height) = (pixbuf.width(), pixbuf.height());
        let channels = usize::try_from(pixbuf.n_channels()).ok()?;
        let stride = usize::try_from(pixbuf.rowstride()).ok()?;
        if channels < 3 || width <= 0 || height <= 0 {
            return None;
        }
        let alpha = pixbuf.has_alpha() && channels >= 4;
        let source = pixbuf.read_pixel_bytes();
        let (columns, rows) = (width as usize, height as usize);
        let mut pixels = vec![0u8; columns * rows * 4];
        for y in 0..rows {
            for x in 0..columns {
                let at = y * stride + x * channels;
                let pixel = source.get(at..at + channels)?;
                let a = if alpha { pixel[3] } else { 255 };
                let premultiplied = |c: u8| ((u16::from(c) * u16::from(a) + 127) / 255) as u8;
                let to = (y * columns + x) * 4;
                pixels[to] = premultiplied(pixel[2]);
                pixels[to + 1] = premultiplied(pixel[1]);
                pixels[to + 2] = premultiplied(pixel[0]);
                pixels[to + 3] = a;
            }
        }
        Some(Self {
            pixels,
            width,
            height,
        })
    }

    /// The picture as a cairo surface, which draws at whatever size the icon is.
    fn into_surface(self) -> Option<ImageSurface> {
        ImageSurface::create_for_data(
            self.pixels,
            Format::ARgb32,
            self.width,
            self.height,
            self.width * 4,
        )
        .ok()
    }
}

/// The size an image of `width` by `height` is decoded at: its own, or scaled to `side` on the long side; `None` for
/// one that has no size or more pixels than `MAX_PIXELS`.
fn decoded_size(width: i32, height: i32, side: i32) -> Option<(i32, i32)> {
    if width <= 0 || height <= 0 || i64::from(width) * i64::from(height) > MAX_PIXELS {
        return None;
    }
    let longest = width.max(height);
    if longest <= side {
        return Some((width, height));
    }
    let scale = f64::from(side) / f64::from(longest);
    let scaled = |length: i32| (f64::from(length) * scale).round().max(1.0) as i32;
    Some((scaled(width), scaled(height)))
}

/// Decodes an image from `bytes` at no more than `side` on the long side, the size being set as soon as the loader has
/// read the header, so the decoder never builds the full picture, and refused (nothing decoded) when the header
/// claims more than `MAX_PIXELS`, whatever the file's size. Quick Look has the same bound.
pub fn decode_scaled(bytes: &[u8], side: i32) -> Option<Pixbuf> {
    let loader = PixbufLoader::new();
    let refused = Rc::new(Cell::new(false));
    let flag = refused.clone();
    loader.connect_size_prepared(move |loader, width, height| {
        match decoded_size(width, height, side) {
            Some((width, height)) => loader.set_size(width, height),
            None => {
                flag.set(true);
                loader.set_size(0, 0);
            }
        }
    });
    let written = loader.write(bytes);
    let closed = loader.close();
    if written.is_err() || closed.is_err() || refused.get() {
        return None;
    }
    loader.pixbuf()
}

/// A picture decoded as [`decode_scaled`] does, then turned the right way up by its own orientation tag (a phone photo
/// is stored sideways with a tag saying so), as Quick Look and the Viewer show it.
pub fn decode_upright(bytes: &[u8], side: i32) -> Option<Pixbuf> {
    let pixbuf = decode_scaled(bytes, side)?;
    Some(pixbuf.apply_embedded_orientation().unwrap_or(pixbuf))
}

/// Who made a cached thumbnail goes in its `tEXt::Software`. Ours from before pictures were turned upright carry none.
const MAKER: &str = "autark-files";

/// Whether a thumbnail found in the cache can be used: made for this file time, and by something that says who it is
/// (ours from before carry no maker and may be sideways, so they are made again).
fn cached_is_current(made_by: Option<&str>, made_for: Option<&str>, mtime: &str) -> bool {
    made_by.is_some() && made_for == Some(mtime)
}

fn seconds(time: Option<SystemTime>) -> u64 {
    time.and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_secs())
}

/// Whether `path` is (or links to) a regular file. The thumbnail code only ever opens these: opening a FIFO would wait
/// for a writer, for ever.
fn is_regular(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file())
}

/// Opens the regular file at `path`: not a FIFO, socket or device. Looked at by name first (which opens nothing), then
/// opened without waiting and looked at again through the open file, which the name may have been swapped under.
fn open_regular(path: &Path) -> std::io::Result<std::fs::File> {
    let not_regular = || std::io::Error::other("not a regular file");
    if !is_regular(path) {
        return Err(not_regular());
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(not_regular());
    }
    Ok(file)
}

/// Up to `max` bytes of what `file` holds.
fn read_from(file: &std::fs::File, max: u64) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(max).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// Up to `max` bytes of the regular file at `path`.
fn read_regular(path: &Path, max: u64) -> Option<Vec<u8>> {
    read_from(&open_regular(path).ok()?, max)
}

/// A program from a `.thumbnailer` entry: the command line with `%i` (input file), `%u` (its URI), `%o` (output file)
/// and `%s` (size) still in it, and the types it covers.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Thumbnailer {
    exec: Vec<String>,
    types: Vec<String>,
}

/// Reads one `.thumbnailer` file. Needs a program that is installed (`TryExec`, or the first word of `Exec`).
fn parse_thumbnailer(text: &str, installed: impl Fn(&str) -> bool) -> Option<Thumbnailer> {
    let mut in_entry = false;
    let (mut exec, mut try_exec, mut types) = (None, None, Vec::new());
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_entry = line == "[Thumbnailer Entry]";
        } else if in_entry && let Some((key, value)) = line.split_once('=') {
            match key.trim() {
                "Exec" => exec = Some(value.trim().to_owned()),
                "TryExec" => try_exec = Some(value.trim().to_owned()),
                "MimeType" => {
                    types = value
                        .split(';')
                        .map(str::trim)
                        .filter(|kind| !kind.is_empty())
                        .map(str::to_owned)
                        .collect();
                }
                _ => {}
            }
        }
    }
    let exec: Vec<String> = exec?.split_whitespace().map(str::to_owned).collect();
    let program = try_exec.as_deref().or(exec.first().map(String::as_str))?;
    (installed(program) && !types.is_empty()).then_some(Thumbnailer { exec, types })
}

/// Whether `program` is a path to an executable or a name found on `PATH`.
fn is_installed(program: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;

    let executable = |path: &Path| {
        std::fs::metadata(path)
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    };
    if program.contains('/') {
        return executable(Path::new(program));
    }
    std::env::var_os("PATH")
        .is_some_and(|dirs| std::env::split_paths(&dirs).any(|dir| executable(&dir.join(program))))
}

/// The thumbnailers installed, read once: `~/.local/share/thumbnailers` first, then the system's.
fn thumbnailers() -> &'static [Thumbnailer] {
    static FOUND: OnceLock<Vec<Thumbnailer>> = OnceLock::new();
    FOUND.get_or_init(|| {
        let mut dirs = vec![glib::user_data_dir().join("thumbnailers")];
        dirs.extend(
            glib::system_data_dirs()
                .into_iter()
                .map(|dir| dir.join("thumbnailers")),
        );
        read_thumbnailers(&dirs, is_installed)
    })
}

fn read_thumbnailers(dirs: &[PathBuf], installed: impl Fn(&str) -> bool) -> Vec<Thumbnailer> {
    let mut found = Vec::new();
    for dir in dirs {
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|file| file.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "thumbnailer"))
            .collect();
        files.sort();
        for file in files {
            if let Some(thumbnailer) = std::fs::read_to_string(&file)
                .ok()
                .and_then(|text| parse_thumbnailer(&text, &installed))
            {
                found.push(thumbnailer);
            }
        }
    }
    found
}

/// The first thumbnailer covering `content_type`.
fn thumbnailer_for<'a>(content_type: &str, from: &'a [Thumbnailer]) -> Option<&'a Thumbnailer> {
    from.iter()
        .find(|thumbnailer| thumbnailer.types.iter().any(|kind| kind == content_type))
}

/// The program and its arguments with the placeholders filled in (no shell is involved). A path that is not UTF-8 stays
/// as it is.
fn command_line(
    thumbnailer: &Thumbnailer,
    input: &Path,
    uri: &str,
    output: &Path,
) -> Vec<OsString> {
    thumbnailer
        .exec
        .iter()
        .map(|word| {
            let mut out = OsString::new();
            let mut plain = String::new();
            let mut chars = word.chars();
            let put = |out: &mut OsString, plain: &mut String, text: &OsStr| {
                out.push(&*plain);
                plain.clear();
                out.push(text);
            };
            while let Some(c) = chars.next() {
                if c != '%' {
                    plain.push(c);
                    continue;
                }
                match chars.next() {
                    Some('i') => put(&mut out, &mut plain, input.as_os_str()),
                    Some('u') => put(&mut out, &mut plain, OsStr::new(uri)),
                    Some('o') => put(&mut out, &mut plain, output.as_os_str()),
                    Some('s') => put(&mut out, &mut plain, OsStr::new(&SIZE.to_string())),
                    Some('%') => plain.push('%'),
                    Some(other) => {
                        plain.push('%');
                        plain.push(other);
                    }
                    None => plain.push('%'),
                }
            }
            out.push(plain);
            out
        })
        .collect()
}

/// Runs the thumbnailer for `input`, giving it `THUMBNAILER_TIME`. It runs in a process group of its own, so that what
/// it started goes with it when time is up.
fn run_thumbnailer(thumbnailer: &Thumbnailer, input: &Path, uri: &str, output: &Path) -> bool {
    use std::process::{Command, Stdio};

    let words = command_line(thumbnailer, input, uri, output);
    let Some((program, args)) = words.split_first() else {
        return false;
    };
    let Ok(mut child) = Command::new(program)
        .args(args)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if start.elapsed() < THUMBNAILER_TIME => {
                std::thread::sleep(Duration::from_millis(25));
            }
            _ => {
                kill_group(child.id());
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// Kills every process of the group `pid` leads (`kill -KILL -- -PID`, run directly, with no shell).
fn kill_group(pid: u32) {
    use std::process::{Command, Stdio};

    let _ = Command::new("kill")
        .arg("-KILL")
        .arg("--")
        .arg(format!("-{pid}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Where a thumbnail for `uri` lives under `base`.
fn cache_name(uri: &str) -> Option<String> {
    glib::compute_checksum_for_string(glib::ChecksumType::Md5, uri).map(|sum| format!("{sum}.png"))
}

/// Notes that the thumbnail for this file could not be made, as the freedesktop spec has it: a tiny PNG under `fail/`.
fn remember_failure(cache: &Path, name: &str, uri: &str, mtime: &str) {
    let dir = cache.join("thumbnails/fail/autark-files");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    if let Some(pixbuf) = Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, true, 8, 1, 1) {
        let _ = pixbuf.savev(
            dir.join(name),
            "png",
            &[("tEXt::Thumb::URI", uri), ("tEXt::Thumb::MTime", mtime)],
        );
    }
}

/// Whether the failure noted for this file still holds (it has not changed since).
fn failed_before(cache: &Path, name: &str, mtime: &str) -> bool {
    let marker = cache.join("thumbnails/fail/autark-files").join(name);
    read_regular(&marker, MAX_CACHED)
        .and_then(|bytes| decode_scaled(&bytes, SIZE))
        .and_then(|marker| marker.option("tEXt::Thumb::MTime"))
        .is_some_and(|value| value == mtime)
}

/// The thumbnail the cache holds under `name`, if it was made for the file time `mtime`.
fn cached_thumbnail(cache: &Path, name: &str, mtime: &str) -> Option<Pixbuf> {
    read_regular(&cache.join("thumbnails/large").join(name), MAX_CACHED)
        .and_then(|bytes| decode_scaled(&bytes, SIZE))
        .filter(|cached| {
            cached_is_current(
                cached.option("tEXt::Software").as_deref(),
                cached.option("tEXt::Thumb::MTime").as_deref(),
                mtime,
            )
        })
}

/// The thumbnail of the file at `path`, from the cache if it is there and not older than the file, else made (and put in
/// the cache). A file without a time is made every time and nothing about it is kept.
fn make(path: &Path, modified: Option<SystemTime>, content_type: &str) -> Option<Rendered> {
    // Nothing is read or run for anything but a regular file, and what is decoded comes from this one open file.
    let file = open_regular(path).ok()?;
    let cache = glib::user_cache_dir();
    // Thumbnails of files in the cache itself would only feed on each other.
    if path.starts_with(cache.join("thumbnails")) {
        return None;
    }
    let uri = gio::File::for_path(path).uri();
    let name = cache_name(uri.as_str())?;
    let dir = cache.join("thumbnails/large");
    let mtime = seconds(modified).to_string();
    let cacheable = modified.is_some();
    if cacheable {
        if let Some(cached) = cached_thumbnail(&cache, &name, &mtime) {
            return Rendered::of(&cached);
        }
        if failed_before(&cache, &name, &mtime) {
            return None;
        }
    }
    let Some(pixbuf) = draw(file, path, uri.as_str(), content_type, &dir, &name) else {
        if cacheable {
            remember_failure(&cache, &name, uri.as_str(), &mtime);
        }
        return None;
    };
    if cacheable {
        let _ = keep(&pixbuf, &cache, &dir, &name, uri.as_str(), &mtime);
    }
    Rendered::of(&pixbuf)
}

/// Puts the thumbnail in the cache, by a temporary file renamed into place.
fn keep(
    pixbuf: &Pixbuf,
    cache: &Path,
    dir: &Path,
    name: &str,
    uri: &str,
    mtime: &str,
) -> Option<()> {
    std::fs::create_dir_all(dir).ok()?;
    let _ = std::fs::set_permissions(
        cache.join("thumbnails"),
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    );
    let temporary = dir.join(format!(".{name}.{}.png", std::process::id()));
    pixbuf
        .savev(
            &temporary,
            "png",
            &[
                ("tEXt::Thumb::URI", uri),
                ("tEXt::Thumb::MTime", mtime),
                ("tEXt::Software", MAKER),
            ],
        )
        .ok()?;
    std::fs::rename(&temporary, dir.join(name)).ok()
}

/// The picture for the file: decoded from `file`'s bytes if it is an image we can read, else made by the thumbnailer for
/// its type (an image type with no loader, a video, a PDF), which only runs for a file that has passed `open_regular`,
/// held open meanwhile.
fn draw(
    file: std::fs::File,
    path: &Path,
    uri: &str,
    content_type: &str,
    dir: &Path,
    name: &str,
) -> Option<Pixbuf> {
    if content_type.starts_with("image/")
        && let Some(picture) =
            read_from(&file, MAX_BYTES).and_then(|bytes| decode_upright(&bytes, SIZE))
    {
        return Some(picture);
    }
    let thumbnailer = thumbnailer_for(content_type, thumbnailers())?;
    std::fs::create_dir_all(dir).ok()?;
    let output = dir.join(format!(".{name}.{}.thumbnailer.png", std::process::id()));
    let ran = run_thumbnailer(thumbnailer, path, uri, &output);
    let pixbuf = ran
        .then(|| read_regular(&output, MAX_CACHED * 4))
        .flatten()
        .and_then(|bytes| decode_scaled(&bytes, SIZE));
    let _ = std::fs::remove_file(&output);
    drop(file);
    pixbuf
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh, empty folder for one test.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("thumbs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Puts a thumbnail of `file` in `cache`, as made for the file time `mtime`.
    fn cache_thumbnail(cache: &Path, file: &Path, mtime: u64) {
        let uri = gio::File::for_path(file).uri();
        let name = cache_name(uri.as_str()).unwrap();
        let pixbuf = Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, true, 8, 200, 100).unwrap();
        pixbuf.fill(0xff00_00ff);
        keep(
            &pixbuf,
            cache,
            &cache.join("thumbnails/large"),
            &name,
            uri.as_str(),
            &mtime.to_string(),
        )
        .unwrap();
    }

    fn mtime(path: &Path) -> u64 {
        seconds(path.symlink_metadata().unwrap().modified().ok())
    }

    /// Which of a folder's peeks have a picture.
    fn pictured(found: &Found) -> Vec<bool> {
        found.pictures.iter().map(Option::is_some).collect()
    }

    #[test]
    fn a_folder_shows_its_first_three_things_by_name_and_no_hidden_one() {
        let names = ["b10.txt", ".hidden", "b9.txt", "a.txt", "c.txt"].map(OsString::from);
        assert_eq!(
            first_names(names.into_iter()),
            ["a.txt", "b9.txt", "b10.txt"].map(OsString::from)
        );
    }

    #[test]
    fn no_more_of_a_folder_is_looked_at_than_the_limit() {
        let taken = Cell::new(0);
        let names = (0..10_000).map(|n| {
            taken.set(taken.get() + 1);
            OsString::from(format!("{n}"))
        });
        assert_eq!(first_names(names).len(), PEEKS);
        assert_eq!(taken.get(), PEEK_SCAN);
    }

    #[test]
    fn a_peek_is_the_cached_thumbnail_when_it_is_current_and_a_page_otherwise() {
        let dir = scratch("peek");
        let (folder, cache) = (dir.join("folder"), dir.join("cache"));
        std::fs::create_dir_all(&folder).unwrap();
        for name in ["a.png", "b.png", "c.txt"] {
            std::fs::write(folder.join(name), b"not read").unwrap();
        }
        cache_thumbnail(&cache, &folder.join("a.png"), mtime(&folder.join("a.png")));
        // Made for an older file of that name.
        cache_thumbnail(&cache, &folder.join("b.png"), 5);
        let found = look_inside(&folder, &cache);
        assert_eq!(pictured(&found), [true, false, false]);
        let small = found.pictures[0].as_ref().unwrap();
        assert_eq!((small.width, small.height), (96, 48), "kept small");
        assert!(!found.complete, "b.png may get its thumbnail later");

        cache_thumbnail(&cache, &folder.join("b.png"), mtime(&folder.join("b.png")));
        let found = look_inside(&folder, &cache);
        assert_eq!(pictured(&found), [true, true, false]);
        assert!(found.complete);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_peek_opens_no_fifo_socket_or_link_target() {
        let dir = scratch("peek-special");
        let (folder, cache) = (dir.join("folder"), dir.join("cache"));
        std::fs::create_dir_all(&folder).unwrap();
        let fifo = folder.join("a.png");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        let _socket = std::os::unix::net::UnixListener::bind(folder.join("b.png")).unwrap();
        let target = dir.join("target.png");
        std::fs::write(&target, b"x").unwrap();
        let link = folder.join("c.png");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        // Thumbnails there for the asking, under the link's own name and under its target's.
        for path in [&fifo, &link, &target] {
            cache_thumbnail(&cache, path, mtime(path));
        }
        cache_thumbnail(&cache, &link, mtime(&target));
        // Returns at once instead of waiting for a writer.
        let found = look_inside(&folder, &cache);
        assert_eq!(pictured(&found), [false, false, false]);

        // A link to a folder is not gone into.
        let other = dir.join("linked");
        std::os::unix::fs::symlink(&folder, &other).unwrap();
        assert!(look_inside(&other, &cache).pictures.is_empty());
        let entry = Entry::read(&other).unwrap();
        assert!(entry.is_dir && !Thumbnails::can_peek(&entry));
        assert!(Thumbnails::can_peek(&Entry::read(&folder).unwrap()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Runs `context` until `done` or for `millis`.
    fn run(context: &glib::MainContext, millis: u64, done: impl Fn() -> bool) {
        let until = std::time::Instant::now() + Duration::from_millis(millis);
        while !done() && std::time::Instant::now() < until {
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_folder_is_read_only_once_its_icon_is_on_screen() {
        let dir = scratch("peek-screen");
        let folder = dir.join("folder");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("a.txt"), b"x").unwrap();
        let entry = Entry::read(&folder).unwrap();
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let thumbnails = Thumbnails::with_cache(dir.join("cache"));
                let screen = Rc::new(Cell::new(Want::Later));
                let shown = Rc::new(Cell::new(0));
                let ask = || {
                    let (screen, shown) = (screen.clone(), shown.clone());
                    thumbnails.peek(
                        &entry,
                        move || screen.get(),
                        move |peeks| shown.set(peeks.len()),
                    );
                };
                ask();
                run(&context, 400, || false);
                assert_eq!((shown.get(), thumbnails.running.get()), (0, 0));

                screen.set(Want::Now);
                thumbnails.nudge();
                run(&context, 3000, || shown.get() > 0);
                assert_eq!(shown.get(), 1);

                // Asked again, it is there at once: nothing is read for it.
                shown.set(0);
                ask();
                assert_eq!((shown.get(), thumbnails.running.get()), (1, 0));
            })
            .unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn asking_does_not_go_through_what_already_waits() {
        let dir = scratch("peek-many");
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let thumbnails = Thumbnails::with_cache(dir.join("cache"));
                let asked = Rc::new(Cell::new(0));
                for n in 0..100 {
                    let folder = dir.join(n.to_string());
                    std::fs::create_dir_all(&folder).unwrap();
                    let asked = asked.clone();
                    let want = move || {
                        asked.set(asked.get() + 1);
                        Want::Later
                    };
                    thumbnails.peek(&Entry::read(&folder).unwrap(), want, |_| {});
                }
                // A view asks for hundreds as it fills: looking at the queue for each would grow as its square.
                assert_eq!(asked.get(), 0);
                run(&context, 400, || false);
                assert_eq!(asked.get(), 100, "once each, when the view has settled");
            })
            .unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn forgetting_drops_what_is_loaded() {
        let thumbnails = Thumbnails::default();
        let surface = ImageSurface::create(Format::ARgb32, 1, 1).unwrap();
        thumbnails
            .loaded
            .borrow_mut()
            .insert(PathBuf::from("/a.png"), None, surface);
        forget(&thumbnails.loaded);
        assert!(thumbnails.loaded.borrow().held.is_empty());
    }

    #[test]
    fn the_queue_serves_the_top_of_the_view_and_keeps_what_waits() {
        let mut queue = Queue::new(3);
        assert_eq!(queue.push(1), None);
        assert_eq!(queue.push(2), None);
        assert_eq!(queue.push(3), None);
        // A fourth pushes the oldest out.
        assert_eq!(queue.push(4), Some(1));
        // 2 is off screen for now, 3 is gone, 4 is on screen.
        let want = |job: &i32| match job {
            2 => Want::Later,
            3 => Want::Gone,
            _ => Want::Now,
        };
        assert_eq!(queue.take(want), (Some(4), vec![3]));
        // What is off screen is still there for when the view scrolls to it.
        assert_eq!(queue.take(|_| Want::Later), (None, vec![]));
        assert_eq!(queue.take(|_| Want::Now), (Some(2), vec![]));
        assert_eq!(queue.take(|_| Want::Now), (None, vec![]));
    }

    #[test]
    fn the_oldest_on_screen_goes_first() {
        let mut queue = Queue::new(8);
        for job in [5, 6, 7] {
            queue.push(job);
        }
        assert_eq!(queue.take(|_| Want::Now), (Some(5), vec![]));
        assert_eq!(queue.take(|_| Want::Now), (Some(6), vec![]));
    }

    #[test]
    fn only_regular_files_are_ever_opened() {
        let dir = std::env::temp_dir().join(format!("thumbs-fifo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join("trap.png");
        let made = std::process::Command::new("mkfifo").arg(&fifo).status();
        if made.is_ok_and(|status| status.success()) {
            assert!(!is_regular(&fifo));
            // Returns at once instead of waiting for a writer.
            assert!(make(&fifo, None, "image/png").is_none());
        }
        let plain = dir.join("plain.png");
        std::fs::write(&plain, b"x").unwrap();
        assert!(is_regular(&plain));
        assert!(!is_regular(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    const PDF: &str = "[Thumbnailer Entry]\nTryExec=evince-thumbnailer\nExec=evince-thumbnailer -s %s %i %o\nMimeType=application/pdf;application/x-pdf;\n";

    #[test]
    fn a_thumbnailer_entry_is_read_and_needs_its_program() {
        let found = parse_thumbnailer(PDF, |program| program == "evince-thumbnailer").unwrap();
        assert_eq!(found.types, ["application/pdf", "application/x-pdf"]);
        assert_eq!(found.exec[0], "evince-thumbnailer");
        assert_eq!(parse_thumbnailer(PDF, |_| false), None);
        assert_eq!(parse_thumbnailer("[Other]\nExec=x\n", |_| true), None);
    }

    #[test]
    fn placeholders_are_filled_without_a_shell() {
        let thumbnailer = parse_thumbnailer(PDF, |_| true).unwrap();
        let words = command_line(
            &thumbnailer,
            Path::new("/home/a/my file; rm -rf.pdf"),
            "file:///x",
            Path::new("/tmp/o.png"),
        );
        assert_eq!(
            words,
            [
                "evince-thumbnailer",
                "-s",
                "256",
                "/home/a/my file; rm -rf.pdf",
                "/tmp/o.png"
            ]
            .map(OsString::from)
        );
    }

    #[test]
    fn a_path_that_is_not_utf8_reaches_the_thumbnailer_unchanged() {
        use std::os::unix::ffi::OsStrExt;
        let thumbnailer = parse_thumbnailer(PDF, |_| true).unwrap();
        let odd = Path::new(OsStr::from_bytes(b"/home/a/bad\xff\xfe.pdf"));
        let words = command_line(&thumbnailer, odd, "file:///x", Path::new("/tmp/o.png"));
        assert_eq!(words[3].as_bytes(), b"/home/a/bad\xff\xfe.pdf");
    }

    #[test]
    fn thumbnailers_are_found_by_type() {
        let dir = std::env::temp_dir().join(format!("thumbs-entries-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("pdf.thumbnailer"), PDF).unwrap();
        std::fs::write(dir.join("notes.txt"), "ignored").unwrap();
        let found = read_thumbnailers(std::slice::from_ref(&dir), |_| true);
        assert_eq!(found.len(), 1);
        assert!(thumbnailer_for("application/pdf", &found).is_some());
        assert!(thumbnailer_for("video/mp4", &found).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A PNG file that has a header and nothing else, whose header says `width` by `height`.
    fn png_header(width: u32, height: u32) -> Vec<u8> {
        fn crc(bytes: &[u8]) -> u32 {
            let mut crc = !0u32;
            for byte in bytes {
                crc ^= u32::from(*byte);
                for _ in 0..8 {
                    crc = if crc & 1 != 0 {
                        (crc >> 1) ^ 0xEDB8_8320
                    } else {
                        crc >> 1
                    };
                }
            }
            !crc
        }
        let mut header = b"IHDR".to_vec();
        header.extend(width.to_be_bytes());
        header.extend(height.to_be_bytes());
        header.extend([8, 2, 0, 0, 0]);
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend(13u32.to_be_bytes());
        png.extend(&header);
        png.extend(crc(&header).to_be_bytes());
        png
    }

    #[test]
    fn a_header_that_claims_too_many_pixels_is_not_decoded() {
        // 3.6 billion pixels in a file of a few dozen bytes.
        assert!(decode_scaled(&png_header(60_000, 60_000), SIZE).is_none());
        assert!(decoded_size(60_000, 60_000, SIZE).is_none());
        assert!(decoded_size(7_000, 7_000, SIZE).is_some());
        assert!(decoded_size(0, 5, SIZE).is_none());
    }

    fn png_of(width: i32, height: i32) -> Vec<u8> {
        let pixbuf = Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, true, 8, width, height).unwrap();
        pixbuf.fill(0x336699ff);
        pixbuf.save_to_bufferv("png", &[]).unwrap()
    }

    #[test]
    fn a_big_image_is_scaled_as_it_is_decoded_and_a_small_one_is_not() {
        let big = decode_scaled(&png_of(1024, 512), SIZE).unwrap();
        assert_eq!((big.width(), big.height()), (256, 128));
        let small = decode_scaled(&png_of(100, 60), SIZE).unwrap();
        assert_eq!((small.width(), small.height()), (100, 60));
    }

    #[test]
    fn pixels_are_handed_over_premultiplied_as_cairo_has_them() {
        let pixbuf = Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, true, 8, 1, 1).unwrap();
        pixbuf.put_pixel(0, 0, 255, 0, 0, 128);
        let rendered = Rendered::of(&pixbuf).unwrap();
        // B, G, R, A.
        assert_eq!(rendered.pixels, [0, 0, 128, 128]);
        assert!(rendered.into_surface().is_some());
    }

    #[test]
    fn memory_keeps_the_most_recently_used_and_forgets_the_rest() {
        let surface = || ImageSurface::create(Format::ARgb32, 1, 1).unwrap();
        let mut lru = Lru::new(2);
        let (a, b, c) = (Path::new("/a"), Path::new("/b"), Path::new("/c"));
        lru.insert(a.to_path_buf(), None, surface());
        lru.insert(b.to_path_buf(), None, surface());
        // Using /a makes /b the oldest.
        assert!(lru.get(a, None).is_some());
        lru.insert(c.to_path_buf(), None, surface());
        assert!(lru.get(b, None).is_none());
        assert!(lru.get(a, None).is_some() && lru.get(c, None).is_some());
        assert_eq!(lru.held.len(), 2);
        // A thumbnail made for another file time is not the one asked for.
        let later = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(5));
        assert!(lru.get(a, later).is_none());
    }

    #[test]
    fn a_whole_process_group_can_be_killed() {
        // Not through the thumbnailer table: a program that ignores its arguments and sleeps.
        let thumbnailer = Thumbnailer {
            exec: vec!["sleep".to_owned(), "30".to_owned()],
            types: vec!["x/y".to_owned()],
        };
        let start = std::time::Instant::now();
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap();
        kill_group(child.id());
        let status = child.wait().unwrap();
        assert!(!status.success());
        assert!(start.elapsed() < Duration::from_secs(5));
        // The line the thumbnailer would run, for completeness.
        assert_eq!(
            command_line(&thumbnailer, Path::new("/i"), "u", Path::new("/o"))[0],
            "sleep"
        );
    }

    /// A JPEG of `width` × `height` whose EXIF says it is stored turned (6: show it a quarter turn clockwise).
    fn jpeg_turned(width: i32, height: i32, orientation: u8) -> Vec<u8> {
        let pixbuf =
            Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, width, height).unwrap();
        pixbuf.fill(0x8080_80ff);
        let jpeg = pixbuf.save_to_bufferv("jpeg", &[]).unwrap();
        let mut exif = vec![0xFF, 0xE1, 0, 34];
        exif.extend_from_slice(b"Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0");
        exif.extend_from_slice(&[orientation, 0, 0, 0, 0, 0, 0, 0]);
        let mut out = jpeg[..2].to_vec();
        out.extend(exif);
        out.extend_from_slice(&jpeg[2..]);
        out
    }

    #[test]
    fn a_phone_photo_is_turned_the_right_way_up() {
        let picture = decode_upright(&jpeg_turned(40, 20, 6), SIZE).unwrap();
        assert_eq!((picture.width(), picture.height()), (20, 40));
        let plain = decode_upright(&jpeg_turned(40, 20, 1), SIZE).unwrap();
        assert_eq!((plain.width(), plain.height()), (40, 20));
    }

    #[test]
    fn our_old_cached_thumbnails_are_made_again() {
        // Ours from before carry no maker: they may be sideways.
        assert!(!cached_is_current(None, Some("5"), "5"));
        assert!(cached_is_current(Some(MAKER), Some("5"), "5"));
        assert!(cached_is_current(
            Some("GNOME::ThumbnailFactory"),
            Some("5"),
            "5"
        ));
        assert!(!cached_is_current(Some(MAKER), Some("4"), "5"));
    }

    #[test]
    fn the_size_limit_is_for_pictures_only() {
        const BIG: u64 = 2 * 1024 * 1024 * 1024;
        assert!(worth_trying(false, BIG, false, || true), "a big video");
        assert!(!worth_trying(false, BIG, true, || false), "a huge picture");
        assert!(worth_trying(false, 1024, true, || false));
        assert!(!worth_trying(true, 0, false, || true), "a folder or FIFO");
    }

    #[test]
    fn the_video_thumbnailer_we_ship_covers_videos() {
        let shipped = parse_thumbnailer(
            include_str!("../data/autark-video.thumbnailer"),
            |program| program == "gst-launch-1.0",
        )
        .unwrap();
        for kind in [
            "video/mp4",
            "video/webm",
            "video/x-matroska",
            "video/quicktime",
        ] {
            assert!(
                thumbnailer_for(kind, std::slice::from_ref(&shipped)).is_some(),
                "{kind}"
            );
        }
        assert!(shipped.exec.iter().any(|word| word.contains("%u")));
        assert!(shipped.exec.iter().any(|word| word.contains("%o")));
    }
}
