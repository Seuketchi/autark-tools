//! Command-line tools as Arch Linux builds and signs them, so that `install ffmpeg` takes minutes and no compiler.
//!
//! They live in a private Arch root, `/var/lib/autark/arch`, that Arch's pacman manages: nothing of theirs is in
//! `/usr` but, for each command of an installed package, a small wrapper in `/usr/bin` (the one folder every login has
//! on its PATH) that runs it through `autark-arch-run`. The wrappers are all autark-pkg's database records of such a
//! package.
//!
//! The root belongs to its own system user, `autark-arch` (the `arch_user` setting), not to the person at the machine,
//! so that nothing they run can change the tools. pacman runs as that user, as uid 0 of a user namespace in bubblewrap,
//! with the system's `/usr` and `/etc` read-only and the private root: an install script is chrooted into the root but
//! a chroot does not hold uid 0, so packages are downloaded first and installed with no network, and pacman's keyring is
//! read-only except to pacman-key.
//!
//! The root in use is never changed in place. Closing it would not put out one of the person's programs that is already
//! inside (its working folder, say), which could run a setuid file before the bit is taken off and so become
//! `autark-arch`. So pacman changes a copy, in `arch-next` beside the root, which only root and `autark-arch` can enter;
//! the setuid bits are taken off there, and then the copy and the root in use are swapped in one step. A change needs
//! room for a second root while it is made. A tool that was running keeps the old root: `autark-arch-run` holds a lock
//! on it, and it is put aside, as `arch-held-<n>`, for a later change to remove.

use std::collections::{BTreeSet, HashMap};
use std::ffi::CString;
use std::fs::{File, Permissions, TryLockError};
use std::io::{IsTerminal, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::Digest;

use crate::build;
use crate::config::Config;
use crate::db::{self, Db, Installed, Item, Kind};
use crate::error::{Context, Result, fail};
use crate::fetch;

/// Where the private root is on every system: Autark's pacman and its `pacman.conf` name no other folder.
const ARCHDIR: &str = "/var/lib/autark/arch";
/// Where a change is made, beside [`ARCHDIR`]: the copy is in `arch` inside it.
const NEXT: &str = "arch-next";
/// An old root that a tool still ran from, beside [`ARCHDIR`] under this name and a number.
const HELD: &str = "arch-held-";
/// Autark's own pacman, off the system's PATH.
const PACMAN: &str = "/usr/lib/autark/pacman";
const WRAPPERS: &str = "/usr/bin";
const RUNNER: &str = "/usr/bin/autark-arch-run";
/// Where a command of this name may already be.
const COMMANDS_IN: [&str; 6] = [WRAPPERS, "/usr/local/bin", "/usr/local/sbin", "/usr/sbin", "/bin", "/sbin"];
/// Which keyring pacman's keys were last filled from.
const KEYRING_NOTE: &str = ".arch-keyring";

pub fn available(config: &Config) -> bool {
    config.path(PACMAN).join("pacman").exists()
}

/// Installs those of `names` that Arch has, after asking, and returns the rest.
pub fn install(config: &Config, db: &Db, names: &[String], yes: bool) -> Result<Vec<String>> {
    let (names, rest): (Vec<String>, Vec<String>) =
        names.iter().cloned().partition(|name| is_package_name(name));
    if names.is_empty() {
        return Ok(rest);
    }
    let root = Root::new(config)?;
    let done = root
        .prepare(db)
        .and_then(|()| take_binaries(config, db, &root, names, rest, yes));
    // However it went, a private root with nothing installed in it is not kept.
    let cleared = db.all().and_then(|all| {
        if all.values().any(Installed::is_arch) {
            root.tidy()
        } else {
            db.drop_note(KEYRING_NOTE)?;
            root.delete()
        }
    });
    match (done, cleared) {
        (Ok(rest), cleared) => cleared.map(|()| rest),
        (Err(why), cleared) => {
            if let Err(also) = cleared {
                eprintln!("autark-pkg: {also}");
            }
            Err(why)
        }
    }
}

fn take_binaries(
    config: &Config,
    db: &Db,
    root: &Root,
    names: Vec<String>,
    mut rest: Vec<String>,
    yes: bool,
) -> Result<Vec<String>> {
    root.run(Net::On, &["pacman", "-Sy", "--noconfirm"])?;
    let mut take = Vec::new();
    for name in names {
        match root.query(&["pacman", "-Si", "--", &name])? {
            Some(about) if confirm(&name, field(&about, "Version"), yes)? => take.push(name),
            _ => rest.push(name),
        }
    }
    if take.is_empty() {
        return Ok(rest);
    }
    let takes: Vec<&str> = take.iter().map(String::as_str).collect();
    // Arch's install scripts compare versions with its pacman's vercmp, so that one goes into the root first.
    let first = !root.has("pacman")?;
    let mut wanted = if first { vec!["pacman"] } else { Vec::new() };
    wanted.extend(&takes);
    // Always with the whole root brought up to date: Arch supports nothing else.
    root.run(Net::On, &with(&["pacman", "-Syuw", "--noconfirm", "--"], &wanted))?;
    let mut tools = Vec::new();
    for name in takes {
        if inspect(config, db, root, name)? {
            tools.push(name);
        } else {
            rest.push(name.to_owned());
        }
    }
    let takes = tools;
    if takes.is_empty() {
        return Ok(rest);
    }
    let pacman: &[&str] = &["pacman", "-Su", "--noconfirm", "--", "pacman"];
    let install = with(&["pacman", "-Su", "--noconfirm", "--"], &takes);
    // One that was there as another's dependency must not go when that other one does.
    let explicit = with(&["pacman", "-D", "--asexplicit", "--"], &takes);
    let mut changes = if first { vec![pacman] } else { Vec::new() };
    changes.extend([&install[..], &explicit[..]]);
    root.apply(&changes)?;
    reconcile(config, db, root, &takes)?;
    Ok(rest)
}

/// After the whole root changed: the wrappers and record of every Arch package, and of the `added` ones.
fn reconcile(config: &Config, db: &Db, root: &Root, added: &[&str]) -> Result<()> {
    let mut names: BTreeSet<String> = db
        .all()?
        .into_values()
        .filter(Installed::is_arch)
        .map(|info| info.name)
        .collect();
    names.extend(added.iter().map(|name| (*name).to_owned()));
    names.iter().try_for_each(|name| record(config, db, root, name))
}

/// Brings the whole private root up to date (Arch supports nothing else), then every package's wrappers and record.
pub fn upgrade(config: &Config, db: &Db) -> Result<()> {
    let root = Root::open(config, db)?;
    root.run(Net::On, &["pacman", "-Syuw", "--noconfirm"])?;
    // No copy for nothing. What it would do, not `-Qu`, which leaves out a package that replaces another. When pacman
    // can't say, the upgrade goes ahead and shows why.
    let todo = root.query(&["pacman", "-Su", "--noconfirm", "--print", "--print-format", "%n"])?;
    if !todo.is_some_and(|names| names.trim().is_empty()) {
        root.apply(&[&["pacman", "-Su", "--noconfirm"]])?;
    }
    root.tidy()?;
    reconcile(config, db, &root, &[])
}

/// Before any run that changes something: removes what earlier runs left beside the private root, as an old root is
/// only kept while a tool runs from it. With something to remove, it first waits for the database lock, as another run
/// may be in the middle of a change. It never stops the run: what goes wrong is only said.
pub fn sweep(config: &Config) {
    if let Err(error) = clear_left(config) {
        eprintln!("autark-pkg: {error}");
    }
}

fn clear_left(config: &Config) -> Result<()> {
    // Only when there is something: opening the database makes its folder.
    let dir = config.path(ARCHDIR);
    if dir.with_file_name(NEXT).symlink_metadata().is_err() && held(&dir)?.is_empty() {
        return Ok(());
    }
    // A copy that is being made is another autark-pkg's: wait for that one.
    let _db = Db::open(config)?;
    let root = Root::new(config)?;
    root.clear_held()?;
    root.clear_next()
}

/// The old roots kept beside `dir`, the private root.
fn held(dir: &Path) -> Result<Vec<PathBuf>> {
    let Some(beside) = dir.parent().filter(|beside| beside.exists()) else {
        return Ok(Vec::new());
    };
    let mut found = Vec::new();
    for entry in std::fs::read_dir(beside).ctx(beside)? {
        let entry = entry.ctx(beside)?;
        if entry.file_name().to_string_lossy().starts_with(HELD) {
            found.push(entry.path());
        }
    }
    Ok(found)
}

/// Removes the packages with the dependencies only they needed, and their wrappers. With the last one the private
/// root goes too.
pub fn remove(config: &Config, db: &Db, names: &[String]) -> Result<()> {
    let root = Root::open(config, db)?;
    // With the last one the whole root goes, so there is nothing to take out of it first.
    let last = db
        .all()?
        .values()
        .filter(|info| info.is_arch())
        .all(|info| names.contains(&info.name));
    let mut there = Vec::new();
    for name in names {
        if !last && root.has(name)? {
            there.push(name.as_str());
        }
    }
    if !there.is_empty() {
        root.apply(&[&with(&["pacman", "-Rns", "--noconfirm", "--"], &there)])?;
    }
    for name in names {
        forget(config, db, name)?;
        println!("   removed {name}");
    }
    if last {
        db.drop_note(KEYRING_NOTE)?;
        root.delete()
    } else {
        root.tidy()
    }
}

/// Drops a package's wrappers and record.
fn forget(config: &Config, db: &Db, name: &str) -> Result<()> {
    remove_wrappers(config, &db.files(name)?)?;
    db.delete(name)
}

/// Removes wrappers that are still as they were written; whatever took one's place is not ours.
fn remove_wrappers(config: &Config, items: &[Item]) -> Result<()> {
    for item in items {
        let path = config.path(&item.path);
        if std::fs::symlink_metadata(&path).is_err() {
            continue;
        }
        if item.kind == Kind::File(fetch::sha256(&path).ok()) {
            std::fs::remove_file(&path).ctx(&path)?;
        } else {
            println!("   kept {} (changed since it was installed)", item.path);
        }
    }
    Ok(())
}

/// Refuses a downloaded package, before anything of it is unpacked, when it is more than a command-line tool or its
/// command would replace one that is there. False, for the source build to take, for a desktop app or one with no
/// command at all, such as a library. The package file is read as the root's owner, inside the sandbox.
fn inspect(config: &Config, db: &Db, root: &Root, name: &str) -> Result<bool> {
    let file = root.required(&["pacman", "-Sddp", "--print-format", "%f", "--", name])?;
    let package = format!("{ARCHDIR}/cache/{}", file.trim());
    let listing = root.required(&["bsdtar", "-tvf", &package])?;
    let Contents { commands, entries } = contents(&listing, name)?;
    for entry in entries {
        if !runs_in_a_terminal(&root.required(&["bsdtar", "-xOf", &package, &entry])?) {
            println!(
                "{name} is a desktop app ({entry}), not a command-line tool: leaving it to a source build, or \
                 install its Flatpak"
            );
            return Ok(false);
        }
    }
    if commands.is_empty() {
        println!("{name} has no command in usr/bin, so it is no command-line tool: leaving it to a source build");
        return Ok(false);
    }
    let owners = db.owners()?;
    let there: Vec<String> = commands
        .iter()
        .filter_map(|command| taken(config, &owners, name, command))
        .collect();
    // Without its own command, or any, what is left is not what was asked for.
    let own = taken(config, &owners, name, name).filter(|_| commands.iter().any(|command| command == name));
    if let Some(path) = own.or_else(|| there.first().filter(|_| there.len() == commands.len()).cloned()) {
        return fail(format!("{name}: {path} already exists, and is not replaced with Arch's"));
    }
    Ok(true)
}

struct Contents {
    /// The names it has in usr/bin.
    commands: Vec<String>,
    /// Its entries for the application menu.
    entries: Vec<String>,
}

/// What `bsdtar -tvf` lists of a package, refusing what a command-line tool does not ship.
fn contents(listing: &str, name: &str) -> Result<Contents> {
    let mut found = Contents {
        commands: Vec::new(),
        entries: Vec::new(),
    };
    for line in listing.lines() {
        let Some((kind, mode, member)) = listed(line) else {
            return fail(format!("{name}: can't read the package's file list: {line:?}"));
        };
        if kind == 'd' {
            continue;
        }
        if let Some(why) = unwanted(member, mode) {
            return fail(format!(
                "{name} {why} ({member}): only command-line tools are installed from Arch's binaries. To build it from \
                 source: `autark-pkg arch {name}`, then `autark-pkg --no-arch install {name}`"
            ));
        }
        if member.starts_with("usr/share/applications/") && member.ends_with(".desktop") {
            found.entries.push(member.to_owned());
        }
        if let Some(command) = member.strip_prefix("usr/bin/")
            && is_command(command)
            && (kind == 'l' || kind == 'h' || mode & 0o111 != 0)
        {
            found.commands.push(command.to_owned());
        }
    }
    Ok(found)
}

/// A line of the listing: the kind of file, its setuid, setgid and execute bits, and its path. Eight columns come
/// before the path: `-rwxr-xr-x  0 root root 12 Jan  1  1970 usr/bin/x`.
fn listed(line: &str) -> Option<(char, u32, &str)> {
    let mut rest = line;
    for _ in 0..8 {
        rest = rest.trim_start();
        rest = &rest[rest.find(' ')?..];
    }
    let shown = line.split_whitespace().next()?.as_bytes();
    let (&kind, bits) = shown.split_first()?;
    if bits.len() < 9 {
        return None;
    }
    let mut mode = 0;
    if matches!(bits[2], b's' | b'S') {
        mode |= 0o4000;
    }
    if matches!(bits[5], b's' | b'S') {
        mode |= 0o2000;
    }
    if [bits[2], bits[5], bits[8]].iter().any(|bit| matches!(bit, b'x' | b's' | b't')) {
        mode |= 0o111;
    }
    let path = rest.strip_prefix(' ')?;
    let link = match kind {
        b'l' => " -> ",
        b'h' => " link to ",
        _ => "",
    };
    let path = match path.split_once(link) {
        Some((path, _)) if !link.is_empty() => path,
        _ => path,
    };
    Some((char::from(kind), mode, path.trim_start_matches("./")))
}

/// Whether a menu entry is for a program of the terminal, such as htop's.
fn runs_in_a_terminal(entry: &str) -> bool {
    entry
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "[Desktop Entry]")
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .filter_map(|line| line.split_once('='))
        .any(|(key, value)| key.trim() == "Terminal" && value.trim() == "true")
}

/// Why a package with this file is more than a command-line tool.
fn unwanted(path: &str, mode: u32) -> Option<&'static str> {
    let under = |dirs: &[&str]| dirs.iter().any(|dir| path.starts_with(dir));
    if mode & 0o4000 != 0 {
        Some("ships a setuid program")
    } else if mode & 0o2000 != 0 {
        Some("ships a setgid program")
    } else if under(&["usr/share/dbus-1/services/", "usr/share/dbus-1/system-services/"])
        || (under(&["usr/lib/systemd/system/", "usr/lib/systemd/user/", "etc/systemd/"])
            && [".service", ".socket", ".timer", ".path"].iter().any(|end| path.ends_with(end)))
    {
        Some("ships a service")
    } else if under(&["usr/lib/modules/"]) || (under(&["usr/src/"]) && path.ends_with("/dkms.conf")) {
        Some("ships kernel modules")
    } else if under(&[
        "usr/lib/dri/",
        "usr/lib/firmware/",
        "usr/lib/modprobe.d/",
        "usr/lib/modules-load.d/",
        "usr/lib/udev/",
        "usr/lib/xorg/modules/",
        "usr/share/vulkan/icd.d/",
    ]) {
        Some("ships a driver or device rules")
    } else {
        None
    }
}

/// The command of this name that someone other than `package` already put on the system.
fn taken(config: &Config, owners: &HashMap<String, String>, package: &str, command: &str) -> Option<String> {
    COMMANDS_IN.iter().map(|dir| format!("{dir}/{command}")).find(|path| {
        owners.get(path).is_some_and(|owner| owner != package) || std::fs::symlink_metadata(config.path(path)).is_ok()
    })
}

/// Gives an installed package its wrappers and its entry in the database, in place of any it had; one that is no
/// longer in the root loses them.
fn record(config: &Config, db: &Db, root: &Root, name: &str) -> Result<()> {
    let Some(version) = root.query(&["pacman", "-Q", "--", name])? else {
        println!("{name} is no longer in Arch: removing its wrappers");
        return forget(config, db, name);
    };
    let version = version.split_whitespace().nth(1).unwrap_or_default().to_owned();
    let files = root.required(&["pacman", "-Qlq", "--", name])?;
    let prefix = format!("{ARCHDIR}/root/usr/bin/");
    remove_wrappers(config, &db.files(name)?)?;
    let owners = db.owners()?;
    let (mut wrappers, mut items) = (Vec::new(), Vec::new());
    for command in files.lines().filter_map(|line| line.strip_prefix(&prefix)) {
        if !is_command(command) || !runs(&root.dir.join("root/usr/bin").join(command)) {
            continue;
        }
        if let Some(path) = taken(config, &owners, name, command) {
            println!("   {command}: {path} already exists, so no wrapper for it");
            continue;
        }
        let script = wrapper(config, name, command)?;
        items.push(Item {
            path: format!("{WRAPPERS}/{command}"),
            kind: Kind::File(Some(fetch::hex(&sha2::Sha256::digest(&script)))),
        });
        wrappers.push((command, script));
    }
    let installed = Installed {
        name: name.to_owned(),
        version: version.clone(),
        // Upgrading and removing it take Autark's pacman, so that one cannot be removed from under it.
        depends: vec!["pacman".into()],
        mode: db::ARCH.into(),
        installed: db::now(),
        archive: None,
        held: false,
    };
    // The record first: a wrapper it does not list would be nobody's file, which nothing may replace.
    db.save(&installed, &items)?;
    for (command, script) in wrappers {
        write_wrapper(config, command, &script)?;
        println!("   {command}: {WRAPPERS}/{command}");
    }
    println!("   installed {name} {version}, Arch's binary");
    Ok(())
}

/// Whether a file of `usr/bin` is something to run: a symlink, or a file with an execute bit.
fn runs(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| {
        meta.is_symlink() || (meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    })
}

fn wrapper(config: &Config, name: &str, command: &str) -> Result<String> {
    let (runner, root) = if config.is_live() {
        (RUNNER.to_owned(), String::new())
    } else {
        let beside = std::env::current_exe()
            .ctx("this program")?
            .with_file_name("autark-arch-run");
        (
            quoted(&beside),
            format!(" --root {}", quoted(&config.root)),
        )
    };
    Ok(format!(
        "#!/bin/sh\n# autark-pkg: {command}, from Arch's {name}, in the private Arch root\nexec {runner}{root} {command} \"$@\"\n"
    ))
}

fn quoted(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', r"'\''"))
}

/// Writes a new wrapper. It never writes over anything.
fn write_wrapper(config: &Config, command: &str, script: &str) -> Result<()> {
    let path = config.path(&format!("{WRAPPERS}/{command}"));
    let dir = config.path(WRAPPERS);
    std::fs::create_dir_all(&dir).ctx(&dir)?;
    let mut file = std::fs::File::options()
        .write(true)
        .create_new(true)
        .open(&path)
        .ctx(&path)?;
    file.write_all(script.as_bytes()).ctx(&path)?;
    file.set_permissions(Permissions::from_mode(0o755)).ctx(&path)
}

fn confirm(name: &str, version: &str, yes: bool) -> Result<bool> {
    println!(
        "{name}: Arch Linux has a signed binary ({version}). It takes minutes and no compiler, where a source build can \
         take hours. It goes into the private Arch root {ARCHDIR}, with a wrapper per command in {WRAPPERS}; the other \
         Arch tools there are brought up to date with it."
    );
    if yes {
        return Ok(true);
    }
    if !std::io::stdin().is_terminal() {
        return fail(format!("pass -y to install Arch's binary of {name}"));
    }
    print!("install Arch's binary? (n builds from source) [Y/n] ");
    std::io::stdout().flush().ctx("stdout")?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer).ctx("stdin")?;
    Ok(matches!(answer.trim().to_lowercase().as_str(), "" | "y" | "yes"))
}

/// A value of `pacman -Si`'s `Name : value` lines.
fn field<'a>(about: &'a str, name: &str) -> &'a str {
    about
        .lines()
        .find_map(|line| {
            let (key, value) = line.split_once(':')?;
            (key.trim() == name).then(|| value.trim())
        })
        .unwrap_or_default()
}

/// What Arch allows in a package's name, so a name is never read as an option or a repository.
fn is_package_name(name: &str) -> bool {
    !name.starts_with(['-', '.'])
        && !name.is_empty()
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "@._+-".contains(c))
}

/// A command name that is safe as a file name and as a word of the wrapper's script.
fn is_command(name: &str) -> bool {
    !name.starts_with(['-', '.'])
        && !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "@._+-".contains(c))
}

fn with<'a>(first: &[&'a str], then: &[&'a str]) -> Vec<&'a str> {
    first.iter().chain(then).copied().collect()
}

#[derive(Clone, Copy, PartialEq)]
enum Net {
    On,
    Off,
}

/// The private root on this system, or the copy of it that is being changed.
struct Root<'a> {
    config: &'a Config,
    dir: PathBuf,
    /// The private root in use, whose downloads and keyring a copy shares.
    live: PathBuf,
    /// Who pacman runs as, when autark-pkg is real root.
    owner: Option<(u32, u32)>,
}

impl<'a> Root<'a> {
    fn open(config: &'a Config, db: &Db) -> Result<Self> {
        let root = Self::new(config)?;
        root.prepare(db)?;
        Ok(root)
    }

    /// The root on this system, not yet touched.
    fn new(config: &'a Config) -> Result<Self> {
        let owner = if config.is_live() && build::is_root() {
            let user = &config.arch_user;
            Some(build::user(user).map_or_else(
                || {
                    fail(format!(
                        "no user {user}, to own the private Arch root: create it (useradd -r -U -M -d {ARCHDIR} -s /usr/bin/false {user})"
                    ))
                },
                Ok,
            )?)
        } else {
            None
        };
        let dir = config.path(ARCHDIR);
        let live = dir.clone();
        Ok(Self { config, dir, live, owner })
    }

    /// Makes the root and pacman's keyring on first use, and fills the keyring again after Autark's
    /// archlinux-keyring changed.
    fn prepare(&self, db: &Db) -> Result<()> {
        let dir = &self.dir;
        self.clear_next()?;
        // The folder above is root's, so this one cannot be swapped for a link; everything inside is made and changed
        // as its owner.
        std::fs::create_dir_all(dir).ctx(dir)?;
        if let Some((uid, gid)) = self.owner {
            std::os::unix::fs::lchown(dir, Some(uid), Some(gid)).ctx(dir)?;
        }
        let made = self
            .as_owner("mkdir")
            .arg("-p")
            .args(["root", "db", "cache", "gnupg", "hooks"].map(|name| dir.join(name)))
            .status()
            .ctx("mkdir")?;
        if !made.success() {
            return fail(format!("can't make the folders of {}", dir.display()));
        }
        // A new root is opened to everyone; one that is closed or has a setuid file in it is cleaned first.
        self.seal()?;
        // pacman's lock left by a run that was killed: only one autark-pkg at a time runs pacman here.
        let unlocked = self.as_owner("rm").args(["-f", "--"]).arg(dir.join("db/db.lck")).status().ctx("rm")?;
        if !unlocked.success() {
            return fail("can't remove pacman's stale lock in the private Arch root");
        }
        self.keyring(db)
    }

    fn keyring(&self, db: &Db) -> Result<()> {
        let mut hash = sha2::Sha256::new();
        for file in ["archlinux.gpg", "archlinux-trusted", "archlinux-revoked"] {
            let path = format!("/usr/share/pacman/keyrings/{file}");
            // A folder standing in for a system has its files over this system's, as the sandbox shows them.
            let keys = std::fs::read(self.config.path(&path)).or_else(|_| std::fs::read(&path));
            hash.update(keys.unwrap_or_default());
        }
        let keyring = fetch::hex(&hash.finalize());
        // With no note, an earlier first run never got through: --init again, which keeps a key it already made.
        let fresh = !self.dir.join("gnupg/pubring.gpg").exists() || db.note(KEYRING_NOTE).is_none();
        if fresh {
            self.keys(&["pacman-key", "--init"])?;
        }
        if fresh || db.note(KEYRING_NOTE).as_deref() != Some(&keyring) {
            self.keys(&["pacman-key", "--populate", "archlinux"])?;
            db.set_note(KEYRING_NOTE, &keyring)?;
        }
        Ok(())
    }

    fn as_owner(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command.current_dir("/");
        if self.config.is_live() {
            command.env_clear().env("PATH", "/usr/bin:/bin");
        }
        let owner = self.owner;
        // SAFETY: umask and drop_to make only async-signal-safe calls, as is required between fork and exec.
        unsafe {
            command.pre_exec(move || {
                // The person's programs read what pacman writes.
                libc::umask(0o022);
                owner.map_or(Ok(()), |(uid, gid)| build::drop_to(uid, gid))
            });
        }
        command
    }

    /// `args` in the sandbox (`tests/arch-root.sh` of the autark repo is the model).
    fn sandbox(&self, net: Net, keyring_writable: bool, args: &[&str]) -> Command {
        self.sandbox_with(net, keyring_writable, true, args)
    }

    /// With `mounts`, the private root has its own `/dev` and `/proc`, which pacman's install scripts need and which
    /// hide what is on disk under them.
    fn sandbox_with(&self, net: Net, keyring_writable: bool, mounts: bool, args: &[&str]) -> Command {
        self.sandbox_beside(net, keyring_writable, mounts, false, args)
    }

    /// With `next`, the folder a change is made in is there too, for the copy into it.
    fn sandbox_beside(&self, net: Net, keyring_writable: bool, mounts: bool, next: bool, args: &[&str]) -> Command {
        let live = self.config.is_live();
        let mut command = self.as_owner(if live { "/usr/bin/bwrap" } else { "bwrap" });
        command.args(["--die-with-parent", "--new-session", "--unshare-user", "--uid", "0", "--gid", "0"]);
        for cap in ["SYS_CHROOT", "CHOWN", "DAC_OVERRIDE", "FOWNER", "FSETID", "SETUID", "SETGID", "SETFCAP"] {
            command.args(["--cap-add", &format!("CAP_{cap}")]);
        }
        command.args(["--unshare-pid", "--unshare-ipc"]);
        if net == Net::Off {
            command.arg("--unshare-net");
        }
        for name in ["usr", "etc"] {
            let system = Path::new("/").join(name);
            let over = self.config.root.join(name);
            // A folder standing in for a system has its pacman and pacman.conf over this system's.
            if !live && over.is_dir() {
                command.arg("--overlay-src").arg(&system);
                command.arg("--overlay-src").arg(over).arg("--ro-overlay").arg(system);
            } else {
                command.arg("--ro-bind").arg(&system).arg(system);
            }
        }
        for (target, link) in [("usr/bin", "/bin"), ("usr/sbin", "/sbin"), ("usr/lib", "/lib")] {
            command.args(["--symlink", target, link]);
        }
        command.args(["--ro-bind", "/lib64", "/lib64", "--dev", "/dev", "--proc", "/proc"]);
        command.args(["--tmpfs", "/tmp", "--tmpfs", "/root"]);
        command.args(["--ro-bind-try", "/run/systemd/resolve", "/run/systemd/resolve"]);
        command.arg("--bind").arg(&self.dir).arg(ARCHDIR);
        // In a copy, where a package's scripts run, what was downloaded and checked cannot be changed.
        command
            .arg(if self.dir == self.live { "--bind" } else { "--ro-bind" })
            .arg(self.live.join("cache"))
            .arg(format!("{ARCHDIR}/cache"));
        command
            .arg(if keyring_writable { "--bind" } else { "--ro-bind" })
            .arg(self.live.join("gnupg"))
            .arg(format!("{ARCHDIR}/gnupg"));
        if next {
            command.arg("--bind").arg(self.next()).arg(Path::new(ARCHDIR).with_file_name(NEXT));
        }
        if mounts {
            command.args(["--dev", &format!("{ARCHDIR}/root/dev"), "--proc", &format!("{ARCHDIR}/root/proc")]);
        }
        command.args(["--chdir", "/tmp", "env", "-i", &format!("PATH={PACMAN}:/usr/bin"), "HOME=/root", "LANG=C.UTF-8"]);
        command.args(args);
        command
    }

    fn check(mut command: Command, args: &[&str]) -> Result<()> {
        let status = command.status().ctx("bwrap")?;
        if !status.success() {
            return fail(format!("{} failed ({status})", args.join(" ")));
        }
        Ok(())
    }

    /// Runs with what it prints shown. With the network, nothing of a package runs.
    fn run(&self, net: Net, args: &[&str]) -> Result<()> {
        Self::check(self.sandbox(net, false, args), args)
    }

    /// pacman-key, the only one that may write the keyring.
    fn keys(&self, args: &[&str]) -> Result<()> {
        Self::check(self.sandbox(Net::Off, true, args), args)
    }

    /// What a question to pacman answers; none when it says no.
    fn query(&self, args: &[&str]) -> Result<Option<String>> {
        let out = self.sandbox(Net::Off, false, args).output().ctx("bwrap")?;
        Ok(out
            .status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned()))
    }

    fn has(&self, name: &str) -> Result<bool> {
        Ok(self.query(&["pacman", "-Q", "--", name])?.is_some())
    }

    /// Drops the downloads of what is not installed.
    fn tidy(&self) -> Result<()> {
        self.run(Net::Off, &["pacman", "-Sc", "--noconfirm"])
    }

    /// Removes the whole root. It goes out of the way in one step first, so that a stop half way leaves no half a
    /// root, with pacman's database listing files that are gone, and a tool still running from it keeps it.
    fn delete(self) -> Result<()> {
        self.clear_next()?;
        let aside = self.make_next()?.join("arch");
        std::fs::rename(&self.dir, &aside).ctx(&self.dir)?;
        self.clear_next()
    }

    /// Makes the folder beside the root that only root and the root's owner can get into.
    fn make_next(&self) -> Result<PathBuf> {
        let next = self.next();
        std::fs::create_dir(&next).ctx(&next)?;
        // Root's, so its owner can pass through to what is in it but not put another folder in its place.
        std::fs::set_permissions(&next, Permissions::from_mode(0o710)).ctx(&next)?;
        if let Some((_, gid)) = self.owner {
            std::os::unix::fs::lchown(&next, None, Some(gid)).ctx(&next)?;
        }
        Ok(next)
    }

    /// Removes a root, as its owner: what is inside is theirs, and may be closed even to them.
    fn remove_tree(&self, dir: &Path) -> Result<()> {
        for (program, before, after) in [
            ("chmod", &["-R", "u+rwX", "--"][..], &[][..]),
            ("find", &[], &["-mindepth", "1", "-delete"]),
        ] {
            let status = self.as_owner(program).args(before).arg(dir).args(after).status().ctx(program)?;
            if !status.success() {
                return fail(format!("{program}: can't remove {}", dir.display()));
            }
        }
        std::fs::remove_dir(dir).ctx(dir)
    }

    fn required(&self, args: &[&str]) -> Result<String> {
        self.query(args)?
            .map_or_else(|| fail(format!("{} failed", args.join(" "))), Ok)
    }

    fn next(&self) -> PathBuf {
        self.live.with_file_name(NEXT)
    }

    /// Makes `changes` to the root, all or none, with no network and no interrupt: in a copy that nobody else can get
    /// into, which is then swapped with the root in use (see the top of this file).
    fn apply(&self, changes: &[&[&str]]) -> Result<()> {
        let _uninterrupted = Uninterrupted::new();
        let done = self.change_a_copy(changes);
        // What is there now: the copy that failed, or the root as it was before.
        if let Err(left) = self.clear_next() {
            eprintln!("autark-pkg: {left}");
        }
        done
    }

    fn change_a_copy(&self, changes: &[&[&str]]) -> Result<()> {
        let next = self.make_next()?;
        let copy = Root {
            config: self.config,
            dir: next.join("arch"),
            live: self.live.clone(),
            owner: self.owner,
        };
        std::fs::create_dir(&copy.dir).ctx(&copy.dir)?;
        if let Some((uid, gid)) = self.owner {
            std::os::unix::fs::lchown(&copy.dir, Some(uid), Some(gid)).ctx(&copy.dir)?;
        }
        // Inside the sandbox, whose uid 0 reads what is closed even to its owner.
        let [root, db, hooks] = ["root", "db", "hooks"].map(|name| format!("{ARCHDIR}/{name}"));
        let into = format!("{}/arch/", Path::new(ARCHDIR).with_file_name(NEXT).display());
        let cp = ["cp", "-a", "--reflink=auto", "--", &root, &db, &hooks, &into];
        Self::check(self.sandbox_beside(Net::Off, false, false, true, &cp), &cp)?;
        for change in changes {
            copy.run(Net::Off, change)?;
        }
        copy.seal()?;
        // What was copied is on disk before the only other one goes.
        let filesystem = File::open(&next).ctx(&next)?;
        // SAFETY: a plain system call on a file that is open.
        if unsafe { libc::syncfs(filesystem.as_raw_fd()) } != 0 {
            return Err(std::io::Error::last_os_error()).ctx(&next);
        }
        exchange(&copy.dir, &self.dir)?;
        // The downloads and the keyring move on to the root now in use. The change is in: lost, they are made again.
        for name in ["cache", "gnupg"] {
            let to = self.dir.join(name);
            if let Err(error) = std::fs::rename(copy.dir.join(name), &to) {
                eprintln!("autark-pkg: {}: {error}; it will be made again", to.display());
            }
        }
        Ok(())
    }

    /// Removes the old roots no tool runs from any longer. One that cannot be removed does not keep the others.
    fn clear_held(&self) -> Result<()> {
        for old in held(&self.live)? {
            match self.clear(&old) {
                Ok(true) => {}
                Ok(false) => println!("   kept the old private Arch root {}: a tool still runs from it", old.display()),
                Err(error) => eprintln!("autark-pkg: {error}"),
            }
        }
        Ok(())
    }

    /// Removes what is in `arch-next`: a copy that failed or whose run was killed, or the root that was swapped out.
    /// One that a tool still runs from is kept, and moved out of the next change's way.
    fn clear_next(&self) -> Result<()> {
        let next = self.next();
        if next.symlink_metadata().is_err() || self.clear(&next)? {
            return Ok(());
        }
        let mut number = 1;
        while next.with_file_name(format!("{HELD}{number}")).symlink_metadata().is_ok() {
            number += 1;
        }
        let aside = next.with_file_name(format!("{HELD}{number}"));
        std::fs::rename(&next, &aside).ctx(&aside)?;
        println!("   kept the old private Arch root {}: a tool still runs from it", aside.display());
        Ok(())
    }

    /// Removes a folder a change left; false, leaving it, when a tool still holds the root in it.
    fn clear(&self, left: &Path) -> Result<bool> {
        let tree = left.join("arch");
        // A run killed while it made these leaves them root's, or closed to the owner of what is in them.
        std::fs::set_permissions(left, Permissions::from_mode(0o710)).ctx(left)?;
        let made = tree.symlink_metadata().is_ok();
        if let Some((uid, gid)) = self.owner {
            std::os::unix::fs::lchown(left, None, Some(gid)).ctx(left)?;
            if made {
                std::os::unix::fs::lchown(&tree, Some(uid), Some(gid)).ctx(&tree)?;
            }
        }
        if made {
            let root = tree.join("root");
            // Locked until it is gone, so a tool that starts now waits, and then finds the root in use. Only a folder is
            // one a tool holds: a link is not followed, and nothing else is waited on.
            let folder = libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK;
            let _unheld = match File::options().read(true).custom_flags(folder).open(&root) {
                Ok(open) => match open.try_lock() {
                    Ok(()) => Some(open),
                    Err(TryLockError::WouldBlock) => return Ok(false),
                    Err(TryLockError::Error(error)) => return Err(error).ctx(&root),
                },
                Err(error)
                    if matches!(error.raw_os_error(), Some(libc::ENOENT | libc::ENOTDIR | libc::ELOOP)) =>
                {
                    None
                }
                Err(error) => return Err(error).ctx(&root),
            };
            self.remove_tree(&tree)?;
        }
        std::fs::remove_dir(left).ctx(left)?;
        Ok(true)
    }

    /// Takes off setuid bits and others' write bits, then opens the root to everyone.
    fn seal(&self) -> Result<()> {
        let gnupg = format!("{ARCHDIR}/gnupg");
        let find = [
            "find", ARCHDIR, "-mindepth", "1", "-path", &gnupg, "-prune", "-o", "!", "-type", "l", "-perm", "/6022",
            "-exec", "chmod", "ug-s,go-w", "{}", "+",
        ];
        Self::check(self.sandbox_with(Net::Off, false, false, &find), &find)?;
        std::fs::set_permissions(&self.dir, Permissions::from_mode(0o755)).ctx(&self.dir)
    }
}

/// Swaps two folders in one step, so there is always a whole private root.
fn exchange(one: &Path, other: &Path) -> Result<()> {
    let name = |path: &Path| CString::new(path.as_os_str().as_bytes()).map_err(std::io::Error::from).ctx(path);
    let (from, to) = (name(one)?, name(other)?);
    // SAFETY: two NUL-terminated paths that outlive the call.
    let swapped = unsafe {
        libc::renameat2(libc::AT_FDCWD, from.as_ptr(), libc::AT_FDCWD, to.as_ptr(), libc::RENAME_EXCHANGE)
    };
    if swapped == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error()).ctx(other)
    }
}

/// Ctrl-C, a closing terminal and `kill` wait while the root is being changed, so a change that was started is
/// finished and cleared up. bubblewrap, started meanwhile, ignores them too.
struct Uninterrupted([libc::sighandler_t; 4]);

const INTERRUPTS: [libc::c_int; 4] = [libc::SIGINT, libc::SIGQUIT, libc::SIGHUP, libc::SIGTERM];

impl Uninterrupted {
    fn new() -> Self {
        // SAFETY: ignoring a signal installs no code of ours.
        Self(INTERRUPTS.map(|signal| unsafe { libc::signal(signal, libc::SIG_IGN) }))
    }
}

impl Drop for Uninterrupted {
    fn drop(&mut self) {
        for (signal, before) in INTERRUPTS.into_iter().zip(self.0) {
            // SAFETY: puts back what was there.
            unsafe { libc::signal(signal, before) };
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    const INSIDE: &str = "AUTARK_TEST_IN_USERNS";

    /// A run killed before it handed the folders of its copy to the private root's owner leaves them root's, which that
    /// owner cannot remove. It takes two users to see: the test runs itself again as uid 0 of a user namespace with
    /// this user's subordinate ids, where id 1 plays the owner; skipped where there are none.
    #[test]
    fn folders_a_killed_run_left_to_root_are_handed_over_and_cleared() {
        if std::env::var_os(INSIDE).is_none() {
            let unshare = || {
                let mut command = Command::new("unshare");
                command.args(["--user", "--map-root-user", "--map-auto"]);
                command
            };
            if build::is_root() || !unshare().arg("true").status().is_ok_and(|status| status.success()) {
                eprintln!("skipped: no user namespace with subordinate ids here");
                return;
            }
            let again = unshare()
                .arg(std::env::current_exe().unwrap())
                .args(["--exact", "archbin::tests::folders_a_killed_run_left_to_root_are_handed_over_and_cleared"])
                .env(INSIDE, "1")
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&again.stdout);
            assert!(again.status.success() && said.contains("1 passed"), "{said}");
            return;
        }
        // Not in the build folder, which the id that plays the owner may not be able to reach.
        let dir = std::env::temp_dir().join(format!("autark-pkg-owner-{}", std::process::id()));
        let next = dir.join(NEXT);
        std::fs::create_dir_all(next.join("arch")).unwrap();
        std::fs::set_permissions(&dir, Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&next, Permissions::from_mode(0o700)).unwrap();
        let config = Config::load(&dir, None, Some(&dir)).unwrap();
        let root = Root {
            config: &config,
            dir: dir.join("arch"),
            live: dir.join("arch"),
            owner: Some((1, 1)),
        };
        let cleared = root.clear_next();
        let left = next.exists();
        std::fs::remove_dir_all(&dir).unwrap();
        cleared.unwrap();
        assert!(!left);
    }
}
