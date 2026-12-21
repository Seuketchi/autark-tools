//! From the contract to a list of items that could be deleted, sorted by what is worth most. Nothing is deleted here;
//! [`crate::run`] does that, and checks everything again first.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::contract::{Entry, Kind, Regen};
use crate::fsx::{self, Kind as FileKind, Root};
use crate::never;

const DAY: i64 = 86400;
/// The first line of a valid `CACHEDIR.TAG`.
const TAG_SIGNATURE: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";

/// Where things are, and what time it is.
#[derive(Clone, Debug)]
pub struct Env {
    /// The canonical home folder.
    pub home: PathBuf,
    pub now: SystemTime,
    /// The log: `~/.local/state/autark/reclaim.log`.
    pub log: PathBuf,
    /// The owner's own folders as `~/.config/user-dirs.dirs` names them (Documents, Pictures and the rest, wherever they
    /// were moved or whatever they are called), on top of the fixed ones in [`never`].
    pub protected: Vec<PathBuf>,
    /// What could not be read while setting up (a `user-dirs.dirs` that exists but cannot be): protections that may be
    /// missing, so a real run is held back like it is for a contract with a problem.
    pub problems: Vec<String>,
}

impl Env {
    /// For the person running this: not root, and a home folder that is theirs.
    pub fn system() -> io::Result<Self> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::other("HOME is not set"))?;
        Self::for_home(&home, rustix::process::geteuid().as_raw())
    }

    /// The environment for `home` and the user with id `euid`. Refused: root; a home that is empty, relative, `/`, or
    /// not owned by `euid`. Anything else would let a stray HOME make the whole disk the contract's reach.
    pub fn for_home(home: &Path, euid: u32) -> io::Result<Self> {
        if euid == 0 {
            return Err(io::Error::other("it must not run as root"));
        }
        if home.as_os_str().is_empty() || !home.is_absolute() {
            return Err(io::Error::other("HOME is empty or not an absolute path"));
        }
        let home = std::fs::canonicalize(home)?;
        if home == Path::new("/") || home.parent().is_none() {
            return Err(io::Error::other("HOME is the root folder"));
        }
        if std::os::unix::fs::MetadataExt::uid(&std::fs::metadata(&home)?) != euid {
            return Err(io::Error::other(
                "HOME is not owned by the user running this",
            ));
        }
        let user_dirs = home.join(".config/user-dirs.dirs");
        let (mut protected, mut problems) = (Vec::new(), Vec::new());
        match std::fs::read_to_string(&user_dirs) {
            Ok(text) => protected = never::user_dirs(&home, &text),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => problems.push(format!("{}: {err}", user_dirs.display())),
        }
        Ok(Self {
            log: home.join(".local/state/autark/reclaim.log"),
            home,
            now: SystemTime::now(),
            protected,
            problems,
        })
    }

    pub fn now_secs(&self) -> i64 {
        self.now
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs() as i64)
    }

    /// Why `path` (canonical) may not be deleted or deleted from: the fixed rules of [`never`], and the owner's folders
    /// from `user-dirs.dirs`.
    pub fn refuse(&self, path: &Path) -> Option<&'static str> {
        never::refuse(&self.home, path).or_else(|| {
            self.protected
                .iter()
                .any(|own| path.starts_with(own) || own.starts_with(path))
                .then_some("it is one of the owner's own folders")
        })
    }
}

/// How far to trust deleting an item.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    /// The contract names it and it matches its age or cap: the timer may delete it.
    Auto,
    /// Only on an explicit confirm for this item.
    Ask,
}

impl Tier {
    pub fn name(self) -> &'static str {
        match self {
            Tier::Auto => "auto",
            Tier::Ask => "ask",
        }
    }
}

/// One thing to delete: a name inside a folder, as listed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// The canonical folder it is in.
    pub root: PathBuf,
    pub name: OsString,
    /// Device and inode when listed: a different one is refused.
    pub ident: (u64, u64),
}

impl Target {
    pub fn path(&self) -> PathBuf {
        self.root.join(&self.name)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Removal {
    /// These names, in order (a trashed file, then its record).
    Targets(Vec<Target>),
    /// The owner's tool for it: `podman image rm`, `ollama rm`.
    Command(Vec<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// Tells it apart in a confirm: the entry and what it is.
    pub id: String,
    pub entry: String,
    pub class: String,
    pub label: String,
    pub tier: Tier,
    /// Disk space it frees.
    pub bytes: u64,
    /// Days since anything in it changed.
    pub idle_days: u64,
    /// The age it had to reach (seconds), checked again at the moment of deleting.
    pub min_age: i64,
    pub regen: Regen,
    pub dev: Option<u64>,
    pub removal: Removal,
}

impl Item {
    /// Bytes freed per cost of getting them back, raised by how long it has sat unused.
    pub fn score(&self) -> f64 {
        self.bytes as f64 / self.regen.cost() * (1.0 + self.idle_days as f64 / 30.0)
    }
}

/// Something a contract names that was left out, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub entry: String,
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Default)]
pub struct Plan {
    pub items: Vec<Item>,
    pub refused: Vec<Refusal>,
}

/// Runs the owner's tools (`podman`, `docker`, `ollama`) so a test can answer for them.
pub trait Runner {
    /// Runs `argv` and returns what it printed; an error if it could not start or failed.
    fn run(&self, argv: &[String]) -> io::Result<String>;
}

/// Runs them for real.
pub struct System;

impl Runner for System {
    fn run(&self, argv: &[String]) -> io::Result<String> {
        let output = std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .stdin(std::process::Stdio::null())
            .output()?;
        if !output.status.success() {
            return Err(io::Error::other(format!(
                "{} exited with {}: {}",
                argv[0],
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

/// Finds what each entry offers. Items are in the order to show: AUTO first, then by [`Item::score`].
pub fn plan(env: &Env, entries: &[Entry], runner: &dyn Runner) -> Plan {
    let mut plan = Plan::default();
    for entry in entries {
        let found = match entry.kind {
            Kind::Children => children(env, entry, &mut plan),
            Kind::Trash => trash(env, entry, &mut plan),
            Kind::Tagged => tagged(env, entry, &mut plan),
            Kind::BigFiles => big_files(env, entry, &mut plan),
            Kind::Podman => images(entry, "podman", runner, &mut plan),
            Kind::Docker => images(entry, "docker", runner, &mut plan),
            Kind::Ollama => models(env, entry, runner, &mut plan),
        };
        if let Err(err) = found {
            plan.refused.push(Refusal {
                entry: entry.id.clone(),
                path: entry.path.clone(),
                reason: err.to_string(),
            });
        }
    }
    plan.items.sort_by(|a, b| {
        a.tier
            .cmp(&b.tier)
            .then(b.score().total_cmp(&a.score()))
            .then_with(|| a.id.cmp(&b.id))
    });
    plan
}

/// Folders whose contents the program itself may offer as AUTO: only what is strictly inside one (`~/.cache/pip` but
/// not `~/.cache`). A contract cannot widen this list; anything else it calls `auto` is only offered, as ASK.
pub const AUTO_ROOTS: [&str; 5] = [
    ".cache",
    ".local/state",
    ".cargo/registry",
    ".npm/_cacache",
    ".gradle/caches",
];

/// What the program lets `entry` be, whatever it says: AUTO needs `auto = true` and one of the Trash, a tree marked
/// `CACHEDIR.TAG`, or a folder inside [`AUTO_ROOTS`]. `root` is the canonical folder the entry looks in.
fn tier(env: &Env, entry: &Entry, root: &Path) -> Tier {
    if !entry.auto {
        return Tier::Ask;
    }
    let allowed = match entry.kind {
        Kind::Trash => true,
        // Trees marked as caches, but only searched for in the places that hold caches: a marker in a projects folder
        // is the project's own business.
        Kind::Tagged => AUTO_ROOTS
            .iter()
            .any(|allowed| root.starts_with(env.home.join(allowed))),
        Kind::Children => AUTO_ROOTS.iter().any(|allowed| {
            let allowed = env.home.join(allowed);
            root.starts_with(&allowed) && root != allowed
        }),
        Kind::BigFiles | Kind::Podman | Kind::Docker | Kind::Ollama => false,
    };
    if allowed { Tier::Auto } else { Tier::Ask }
}

/// The canonical folder an entry names, if it exists and is somewhere that may be deleted from. A missing folder is not
/// a refusal; a link that leads elsewhere, or a place that is off limits, is.
fn root_of(env: &Env, path: &Path, scan_only: bool) -> io::Result<Option<PathBuf>> {
    let canonical = match std::fs::canonicalize(path) {
        Ok(canonical) => canonical,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    // A folder to look through (not to delete) may be the home folder itself; its items are checked one by one.
    let allowed = scan_only && canonical == env.home;
    if !allowed && let Some(reason) = env.refuse(&canonical) {
        return Err(io::Error::other(format!(
            "{} is refused: {reason}",
            canonical.display()
        )));
    }
    if !canonical.starts_with(&env.home) {
        return Err(io::Error::other("it is outside the home folder"));
    }
    if canonical != path {
        // A link on the way: say so, rather than go somewhere the contract did not name.
        return Err(io::Error::other(format!(
            "it leads through a link to {}",
            canonical.display()
        )));
    }
    Ok(Some(canonical))
}

fn age_limit(entry: &Entry, default_days: u64) -> i64 {
    entry.min_age_days.unwrap_or(default_days) as i64 * DAY
}

struct Seen {
    name: OsString,
    scan: fsx::Scan,
    kind: FileKind,
    ident: (u64, u64),
    dev: u64,
}

/// Looks at one name in a folder for an item: refuses links and anything off limits, and returns what is inside.
fn inspect(
    env: &Env,
    entry: &Entry,
    root: &Root,
    root_path: &Path,
    child: &fsx::Child,
    refused: &mut Vec<Refusal>,
) -> Option<Seen> {
    let path = root_path.join(&child.name);
    let mut refuse = |reason: String| {
        refused.push(Refusal {
            entry: entry.id.clone(),
            path: path.display().to_string(),
            reason,
        });
        None
    };
    match child.kind {
        FileKind::Symlink => return refuse("it is a link".into()),
        FileKind::Other => return None,
        FileKind::File | FileKind::Dir => {}
    }
    if let Some(reason) = env.refuse(&path) {
        return refuse(reason.into());
    }
    match root.scan(&child.name) {
        Ok(scan) => match scan.forbidden.clone() {
            Some(reason) => refuse(reason),
            None => Some(Seen {
                name: child.name.clone(),
                scan,
                kind: child.kind,
                ident: (child.dev, child.ino),
                dev: child.dev,
            }),
        },
        Err(err) => refuse(err.to_string()),
    }
}

/// What a look through an entry's folder shares.
struct Walk<'a> {
    env: &'a Env,
    entry: &'a Entry,
    /// The entry's own folder, which ids are relative to.
    top: &'a Path,
    tier: Tier,
}

fn item_for(walk: &Walk, dir_path: &Path, seen: &Seen, min_age: i64) -> Item {
    let name = seen.name.to_string_lossy().into_owned();
    // Two things of one name in different folders are different items.
    let relative = dir_path
        .strip_prefix(walk.top)
        .unwrap_or(Path::new(""))
        .join(&seen.name);
    Item {
        id: format!("{}:{}", walk.entry.id, relative.to_string_lossy()),
        entry: walk.entry.id.clone(),
        class: walk.entry.class.clone(),
        label: dir_path.join(&name).display().to_string(),
        tier: walk.tier,
        bytes: seen.scan.bytes,
        idle_days: (walk.env.now_secs() - seen.scan.newest).max(0) as u64 / DAY as u64,
        min_age,
        regen: walk.entry.regen,
        dev: Some(seen.dev),
        removal: Removal::Targets(vec![Target {
            root: dir_path.to_owned(),
            name: seen.name.clone(),
            ident: seen.ident,
        }]),
    }
}

fn children(env: &Env, entry: &Entry, plan: &mut Plan) -> io::Result<()> {
    let path = entry.expand(&env.home);
    let Some(root_path) = root_of(env, &path, false)? else {
        return Ok(());
    };
    let root = Root::open(&root_path)?;
    let walk = Walk {
        env,
        entry,
        top: &root_path,
        tier: tier(env, entry, &root_path),
    };
    // A cap on size makes age no condition: the oldest go first until it is met.
    let min_age = age_limit(entry, if entry.max_bytes.is_some() { 0 } else { 7 });
    let mut seen: Vec<Seen> = Vec::new();
    for child in root.children()? {
        if let Some(found) = inspect(env, entry, &root, &root_path, &child, &mut plan.refused)
            && env.now_secs() - found.scan.newest >= min_age
        {
            seen.push(found);
        }
    }
    if let Some(cap) = entry.max_bytes {
        // Oldest first; the newest is never offered, so a log being written to stays.
        seen.sort_by_key(|found| found.scan.newest);
        let mut total: u64 = seen.iter().map(|found| found.scan.bytes).sum();
        let mut over = Vec::new();
        while total > cap && seen.len() > 1 {
            let oldest = seen.remove(0);
            total -= oldest.scan.bytes;
            over.push(oldest);
        }
        seen = over;
    }
    for found in seen {
        let _ = found.kind;
        plan.items
            .push(item_for(&walk, &root_path, &found, min_age));
    }
    Ok(())
}

/// Days from 1970-01-01 to a civil date (proleptic Gregorian).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// `DeletionDate=2026-10-01T12:30:00` from a `.trashinfo` file as seconds since the epoch. The date is in local time and
/// says nothing of the zone; it is read as UTC, so it can be off by up to a day. [`trash`] allows for that.
pub fn deletion_date(info: &str) -> Option<i64> {
    let value = info
        .lines()
        .find_map(|line| line.trim().strip_prefix("DeletionDate="))?;
    let (date, time) = value.trim().split_once('T')?;
    let mut date = date.split('-').map(|part| part.parse::<i64>().ok());
    let (year, month, day) = (date.next()??, date.next()??, date.next()??);
    let mut time = time.split(':').map(|part| part.parse::<i64>().ok());
    let (hour, minute, second) = (time.next()??, time.next()??, time.next()??);
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    Some(days_from_civil(year, month, day) * DAY + hour * 3600 + minute * 60 + second)
}

fn trash(env: &Env, entry: &Entry, plan: &mut Plan) -> io::Result<()> {
    let base = env.home.join(".local/share/Trash");
    let (files_path, info_path) = (base.join("files"), base.join("info"));
    let (Some(files_path), Some(info_path)) = (
        root_of(env, &files_path, false)?,
        root_of(env, &info_path, false)?,
    ) else {
        return Ok(());
    };
    let (files, info) = (Root::open(&files_path)?, Root::open(&info_path)?);
    // One more day than asked, for the zone the date does not name.
    let min_age = age_limit(entry, 30) + DAY;
    let listed = files.children()?;
    for record in info.children()? {
        let record_name = record.name.to_string_lossy().into_owned();
        let Some(name) = record_name.strip_suffix(".trashinfo") else {
            continue;
        };
        if record.kind != FileKind::File {
            continue;
        }
        let Some(thing) = listed.iter().find(|thing| thing.name == name) else {
            continue;
        };
        let Some(deleted) = info
            .read_start(&record.name, 4096)
            .ok()
            .and_then(|bytes| deletion_date(&String::from_utf8_lossy(&bytes)))
        else {
            continue;
        };
        if env.now_secs() - deleted < min_age {
            continue;
        }
        let Some(seen) = inspect(env, entry, &files, &files_path, thing, &mut plan.refused) else {
            continue;
        };
        let walk = Walk {
            env,
            entry,
            top: &files_path,
            tier: tier(env, entry, &files_path),
        };
        let mut item = item_for(&walk, &files_path, &seen, 0);
        item.idle_days = ((env.now_secs() - deleted) / DAY).max(0) as u64;
        item.bytes += record.bytes;
        item.label = format!("Trash: {name}");
        if let Removal::Targets(targets) = &mut item.removal {
            targets.push(Target {
                root: info_path.clone(),
                name: record.name.clone(),
                ident: (record.dev, record.ino),
            });
        }
        plan.items.push(item);
    }
    Ok(())
}

fn is_tag(root: &Root, name: &str) -> bool {
    root.read_start(std::ffi::OsStr::new(name), TAG_SIGNATURE.len())
        .is_ok_and(|bytes| bytes == TAG_SIGNATURE)
}

fn tagged(env: &Env, entry: &Entry, plan: &mut Plan) -> io::Result<()> {
    let path = entry.expand(&env.home);
    let Some(root_path) = root_of(env, &path, false)? else {
        return Ok(());
    };
    let root = Root::open(&root_path)?;
    let min_age = age_limit(entry, 7);
    let walk = Walk {
        env,
        entry,
        top: &root_path,
        tier: tier(env, entry, &root_path),
    };
    find_tagged(
        &walk,
        &root,
        &root_path,
        entry.max_depth.unwrap_or(4),
        min_age,
        plan,
    )
}

fn find_tagged(
    walk: &Walk,
    dir: &Root,
    dir_path: &Path,
    depth: usize,
    min_age: i64,
    plan: &mut Plan,
) -> io::Result<()> {
    let (env, entry) = (walk.env, walk.entry);
    for child in dir.children()? {
        if child.kind != FileKind::Dir || child.dev != dir.dev || never::forbidden_name(&child.name)
        {
            continue;
        }
        let Ok(sub) = dir.sub(&child.name) else {
            continue;
        };
        let path = dir_path.join(&child.name);
        if is_tag(&sub, "CACHEDIR.TAG") {
            if let Some(seen) = inspect(env, entry, dir, dir_path, &child, &mut plan.refused)
                && env.now_secs() - seen.scan.newest >= min_age
            {
                plan.items.push(item_for(walk, dir_path, &seen, min_age));
            }
        } else if depth > 1 && env.refuse(&path).is_none() {
            find_tagged(walk, &sub, &path, depth - 1, min_age, plan)?;
        }
    }
    Ok(())
}

fn big_files(env: &Env, entry: &Entry, plan: &mut Plan) -> io::Result<()> {
    let path = entry.expand(&env.home);
    let Some(root_path) = root_of(env, &path, true)? else {
        return Ok(());
    };
    let root = Root::open(&root_path)?;
    let (min_bytes, min_age) = (entry.min_bytes.unwrap_or(1 << 30), age_limit(entry, 180));
    let walk = Walk {
        env,
        entry,
        top: &root_path,
        tier: Tier::Ask,
    };
    find_big(
        &walk,
        &root,
        &root_path,
        entry.max_depth.unwrap_or(4),
        (min_bytes, min_age),
        plan,
    )
}

fn find_big(
    walk: &Walk,
    dir: &Root,
    dir_path: &Path,
    depth: usize,
    (min_bytes, min_age): (u64, i64),
    plan: &mut Plan,
) -> io::Result<()> {
    let (env, entry) = (walk.env, walk.entry);
    for child in dir.children()? {
        let path = dir_path.join(&child.name);
        let hidden = child.name.as_encoded_bytes().first() == Some(&b'.');
        match child.kind {
            FileKind::Dir if depth > 1 && !hidden && child.dev == dir.dev => {
                if env.refuse(&path).is_none()
                    && let Ok(sub) = dir.sub(&child.name)
                {
                    find_big(walk, &sub, &path, depth - 1, (min_bytes, min_age), plan)?;
                }
            }
            FileKind::File
                if child.bytes >= min_bytes && env.now_secs() - child.modified >= min_age =>
            {
                if let Some(seen) = inspect(env, entry, dir, dir_path, &child, &mut plan.refused) {
                    plan.items.push(item_for(walk, dir_path, &seen, min_age));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// A size as podman, docker and ollama print it: `1.2GB`, `4.7 GB`, `850 MB`, decimal units.
pub fn parse_size(text: &str) -> Option<u64> {
    let text = text.trim();
    let split = text.find(|c: char| c.is_ascii_alphabetic())?;
    let number: f64 = text[..split].trim().parse().ok()?;
    let unit = match text[split..].trim().to_ascii_lowercase().as_str() {
        "b" => 1.0,
        "kb" => 1e3,
        "mb" => 1e6,
        "gb" => 1e9,
        "tb" => 1e12,
        _ => return None,
    };
    Some((number * unit) as u64)
}

/// `podman images --format '{{.ID}}\t{{.Repository}}:{{.Tag}}\t{{.Size}}'`: id, name and size of each image.
pub fn parse_images(text: &str) -> Vec<(String, String, u64)> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let (id, name, size) = (fields.next()?, fields.next()?, fields.next()?);
            let valid = !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric());
            valid.then(|| {
                (
                    id.to_owned(),
                    name.to_owned(),
                    parse_size(size).unwrap_or(0),
                )
            })
        })
        .collect()
}

/// `ollama list`: a header, then name, id, size and age in columns separated by two or more spaces.
pub fn parse_models(text: &str) -> Vec<(String, u64)> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let columns: Vec<&str> = line
                .split("  ")
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .collect();
            let (name, size) = (columns.first()?, columns.get(2)?);
            Some(((*name).to_owned(), parse_size(size)?))
        })
        .collect()
}

fn command_item(entry: &Entry, id: &str, label: String, bytes: u64, argv: Vec<String>) -> Item {
    Item {
        id: format!("{}:{id}", entry.id),
        entry: entry.id.clone(),
        class: entry.class.clone(),
        label,
        tier: Tier::Ask,
        bytes,
        idle_days: 0,
        min_age: 0,
        regen: entry.regen,
        dev: None,
        removal: Removal::Command(argv),
    }
}

fn images(entry: &Entry, tool: &str, runner: &dyn Runner, plan: &mut Plan) -> io::Result<()> {
    let argv = [
        tool,
        "images",
        "--format",
        "{{.ID}}\t{{.Repository}}:{{.Tag}}\t{{.Size}}",
    ]
    .map(String::from);
    // The tool not being there, or its service not running, only means there is nothing to offer.
    let Ok(text) = runner.run(&argv) else {
        return Ok(());
    };
    // One row per tag: an image with several is one item, removed by naming every tag (the last one removed takes the
    // image). `podman image rm <id>` on an image with tags is refused.
    let mut found: Vec<(String, Vec<String>, u64)> = Vec::new();
    for (id, name, bytes) in parse_images(&text) {
        let tag = (!name.contains("<none>")).then_some(name);
        match found.iter_mut().find(|(known, ..)| *known == id) {
            Some((_, tags, _)) => tags.extend(tag),
            None => found.push((id, tag.into_iter().collect(), bytes)),
        }
    }
    for (id, tags, bytes) in found {
        let mut remove = vec![tool.to_owned(), "image".into(), "rm".into()];
        let label = if tags.is_empty() {
            remove.push(id.clone());
            format!("{tool} image {id}")
        } else {
            remove.extend(tags.iter().cloned());
            format!("{tool} image {}", tags.join(", "))
        };
        plan.items
            .push(command_item(entry, &id, label, bytes, remove));
    }
    Ok(())
}

fn models(env: &Env, entry: &Entry, runner: &dyn Runner, plan: &mut Plan) -> io::Result<()> {
    let _ = env;
    let Ok(text) = runner.run(&["ollama", "list"].map(String::from)) else {
        return Ok(());
    };
    for (name, bytes) in parse_models(&text) {
        let remove = ["ollama", "rm", &name].map(String::from).to_vec();
        plan.items.push(command_item(
            entry,
            &name,
            format!("Ollama model {name}"),
            bytes,
            remove,
        ));
    }
    Ok(())
}
