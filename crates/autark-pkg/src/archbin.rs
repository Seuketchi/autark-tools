//! Command-line tools as Arch Linux builds and signs them, so that `install ffmpeg` takes minutes and no compiler.
//!
//! They live in a private Arch root, `/var/lib/autark/arch`, that Arch's pacman manages: nothing of theirs is in
//! `/usr`. Each command of an installed package gets a small wrapper in `/usr/local/bin` that runs it through
//! `autark-arch-run`. The wrappers are all autark-pkg's database records of such a package.
//!
//! The root belongs to its own system user, `autark-arch` (the `arch_user` setting), not to the person at the machine,
//! so that nothing they run can change the tools. pacman runs as that user, as uid 0 of a user namespace in bubblewrap,
//! with the system's `/usr` and `/etc` read-only and the private root: an install script is chrooted into the root but
//! a chroot does not hold uid 0, so packages are downloaded first and installed with no network, and pacman's keyring is
//! read-only except to pacman-key. Setuid bits are taken off afterwards, and the root is closed to everyone else until
//! they are.

use std::collections::HashMap;
use std::fs::Permissions;
use std::io::{IsTerminal, Write};
use std::os::unix::fs::PermissionsExt;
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
/// Autark's own pacman, off the system's PATH.
const PACMAN: &str = "/usr/lib/autark/pacman";
const WRAPPERS: &str = "/usr/local/bin";
const RUNNER: &str = "/usr/bin/autark-arch-run";
/// Where a command of this name may already be.
const COMMANDS_IN: [&str; 6] = [WRAPPERS, "/usr/local/sbin", "/usr/bin", "/usr/sbin", "/bin", "/sbin"];
/// Which keyring pacman's keys were last filled from.
const KEYRING_NOTE: &str = ".arch-keyring";

pub fn available(config: &Config) -> bool {
    config.path(PACMAN).join("pacman").exists()
}

/// Installs those of `names` that Arch has, after asking, and returns the rest.
pub fn install(config: &Config, db: &Db, names: &[String], yes: bool) -> Result<Vec<String>> {
    let (names, mut rest): (Vec<String>, Vec<String>) =
        names.iter().cloned().partition(|name| is_package_name(name));
    if names.is_empty() {
        return Ok(rest);
    }
    let root = Root::open(config, db)?;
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
    let first = root.query(&["pacman", "-Q", "--", "pacman"])?.is_none();
    let mut wanted = if first { vec!["pacman"] } else { Vec::new() };
    wanted.extend(&takes);
    // Always with the whole root brought up to date: Arch supports nothing else.
    root.run(Net::On, &with(&["pacman", "-Syuw", "--noconfirm", "--"], &wanted))?;
    let mut tools = Vec::new();
    for name in takes {
        if inspect(config, db, &root, name)? {
            tools.push(name);
        } else {
            println!("{name} has no command in usr/bin, so it is no command-line tool: building it from source instead");
            rest.push(name.to_owned());
        }
    }
    let takes = tools;
    if takes.is_empty() {
        return Ok(rest);
    }
    if first {
        root.apply(&["pacman", "-Su", "--noconfirm", "--", "pacman"])?;
    }
    root.apply(&with(&["pacman", "-Su", "--noconfirm", "--"], &takes))?;
    // One that was there as another's dependency must not go when that other one does.
    root.apply(&with(&["pacman", "-D", "--asexplicit", "--"], &takes))?;
    for name in &takes {
        record(config, db, &root, name)?;
    }
    Ok(rest)
}

/// Brings the whole private root up to date (Arch supports nothing else), then every package's wrappers and record.
pub fn upgrade(config: &Config, db: &Db) -> Result<()> {
    let root = Root::open(config, db)?;
    root.run(Net::On, &["pacman", "-Syuw", "--noconfirm"])?;
    root.apply(&["pacman", "-Su", "--noconfirm"])?;
    root.tidy()?;
    for (name, info) in db.all()? {
        if !info.is_arch() {
            continue;
        }
        if root.has(&name)? {
            record(config, db, &root, &name)?;
        } else {
            println!("{name} is no longer in Arch: removing its wrappers");
            forget(config, db, &name)?;
        }
    }
    Ok(())
}

/// Removes the packages with the dependencies only they needed, and their wrappers. With the last one the private
/// root goes too.
pub fn remove(config: &Config, db: &Db, names: &[String]) -> Result<()> {
    let root = Root::open(config, db)?;
    let mut there = Vec::new();
    for name in names {
        if root.has(name)? {
            there.push(name.as_str());
        }
    }
    if !there.is_empty() {
        root.apply(&with(&["pacman", "-Rns", "--noconfirm", "--"], &there))?;
    }
    for name in names {
        forget(config, db, name)?;
        println!("   removed {name}");
    }
    if db.all()?.values().any(Installed::is_arch) {
        root.tidy()
    } else {
        db.drop_note(KEYRING_NOTE)?;
        root.delete()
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
/// command would replace one that is there. False for one with no command at all, such as a library.
fn inspect(config: &Config, db: &Db, root: &Root, name: &str) -> Result<bool> {
    let file = root.required(&["pacman", "-Sddp", "--print-format", "%f", "--", name])?;
    let commands = commands_of(&root.dir.join("cache").join(file.trim()), name)?;
    if commands.is_empty() {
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

/// The commands of a package file, refusing what a command-line tool does not ship.
fn commands_of(path: &Path, name: &str) -> Result<Vec<String>> {
    let file = std::fs::File::open(path).ctx(path)?;
    let mut archive = tar::Archive::new(zstd::Decoder::new(file).ctx(path)?);
    let mut commands = Vec::new();
    for entry in archive.entries().ctx(path)? {
        let entry = entry.ctx(path)?;
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            continue;
        }
        let mode = entry.header().mode().ctx(path)?;
        let member = entry.path().ctx(path)?.to_string_lossy().into_owned();
        let member = member.trim_start_matches("./");
        if let Some(why) = unwanted(member, mode) {
            return fail(format!(
                "{name} {why} ({member}): only command-line tools are installed from Arch's binaries. To build it from \
                 source: `autark-pkg arch {name}`, then `autark-pkg --no-arch install {name}`"
            ));
        }
        if let Some(command) = member.strip_prefix("usr/bin/")
            && is_command(command)
            && (kind.is_symlink() || kind.is_hard_link() || mode & 0o111 != 0)
        {
            commands.push(command.to_owned());
        }
    }
    Ok(commands)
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
    COMMANDS_IN.iter().map(|dir| format!("{dir}/{command}")).find(|path| match owners.get(path) {
        Some(owner) => owner != package,
        None => std::fs::symlink_metadata(config.path(path)).is_ok(),
    })
}

/// Gives an installed package its wrappers and its entry in the database, in place of any it had.
fn record(config: &Config, db: &Db, root: &Root, name: &str) -> Result<()> {
    let version = root.required(&["pacman", "-Q", "--", name])?;
    let version = version.split_whitespace().nth(1).unwrap_or_default().to_owned();
    let files = root.required(&["pacman", "-Qlq", "--", name])?;
    let prefix = format!("{ARCHDIR}/root/usr/bin/");
    remove_wrappers(config, &db.files(name)?)?;
    let owners = db.owners()?;
    let mut items = Vec::new();
    for command in files.lines().filter_map(|line| line.strip_prefix(&prefix)) {
        if !is_command(command) || !runs(&root.dir.join("root/usr/bin").join(command)) {
            continue;
        }
        if let Some(path) = taken(config, &owners, name, command) {
            println!("   {command}: {path} already exists, so no wrapper for it");
            continue;
        }
        let script = wrapper(config, name, command)?;
        if let Some(item) = write_wrapper(config, command, &script)? {
            println!("   {command}: {}", item.path);
            items.push(item);
        }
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
    db.save(&installed, &items)?;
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

/// Writes a new wrapper. It never writes over anything: what is there stays, and there is no wrapper then.
fn write_wrapper(config: &Config, command: &str, script: &str) -> Result<Option<Item>> {
    let target = format!("{WRAPPERS}/{command}");
    let path = config.path(&target);
    let dir = config.path(WRAPPERS);
    std::fs::create_dir_all(&dir).ctx(&dir)?;
    match std::fs::File::options().write(true).create_new(true).open(&path) {
        Ok(mut file) => {
            file.write_all(script.as_bytes()).ctx(&path)?;
            file.set_permissions(Permissions::from_mode(0o755)).ctx(&path)?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            println!("   {command}: {target} already exists, so no wrapper for it");
            return Ok(None);
        }
        Err(error) => return fail(format!("{}: {error}", path.display())),
    }
    Ok(Some(Item {
        path: target,
        kind: Kind::File(Some(fetch::sha256(&path)?)),
    }))
}

fn confirm(name: &str, version: &str, yes: bool) -> Result<bool> {
    println!(
        "{name}: Arch Linux has a signed binary ({version}). It takes minutes and no compiler, where a source build can \
         take hours, and it goes into the private Arch root {ARCHDIR}, not /usr."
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

/// The private root on this system.
struct Root<'a> {
    config: &'a Config,
    dir: PathBuf,
    /// Who pacman runs as, when autark-pkg is real root.
    owner: Option<(u32, u32)>,
}

impl<'a> Root<'a> {
    /// Makes the root and pacman's keyring on first use, and fills the keyring again after Autark's
    /// archlinux-keyring changed.
    fn open(config: &'a Config, db: &Db) -> Result<Self> {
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
        // The folder above is root's, so this one cannot be swapped for a link; everything inside is made and changed
        // as its owner.
        std::fs::create_dir_all(&dir).ctx(&dir)?;
        if let Some((uid, gid)) = owner {
            std::os::unix::fs::lchown(&dir, Some(uid), Some(gid)).ctx(&dir)?;
        }
        let root = Self { config, dir, owner };
        let made = root
            .as_owner("mkdir")
            .arg("-p")
            .args(["root", "db", "cache", "gnupg", "hooks"].map(|name| root.dir.join(name)))
            .status()
            .ctx("mkdir")?;
        if !made.success() {
            return fail(format!("can't make the folders of {}", root.dir.display()));
        }
        // A run cut short leaves the root closed, maybe with a setuid file in it: clean it before opening it.
        root.seal()?;
        // pacman's lock left by a run that was killed: only one autark-pkg at a time runs pacman here.
        let unlocked = root.as_owner("rm").args(["-f", "--"]).arg(root.dir.join("db/db.lck")).status().ctx("rm")?;
        if !unlocked.success() {
            return fail("can't remove pacman's stale lock in the private Arch root");
        }
        root.keyring(db)?;
        Ok(root)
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
        command
            .arg(if keyring_writable { "--bind" } else { "--ro-bind" })
            .arg(self.dir.join("gnupg"))
            .arg(format!("{ARCHDIR}/gnupg"));
        command.args(["--dev", &format!("{ARCHDIR}/root/dev"), "--proc", &format!("{ARCHDIR}/root/proc")]);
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

    /// Removes the whole root, as its owner: what is inside is theirs, and may be closed even to them.
    fn delete(self) -> Result<()> {
        for (program, before, after) in [
            ("chmod", &["-R", "u+rwX", "--"][..], &[][..]),
            ("find", &[], &["-mindepth", "1", "-delete"]),
        ] {
            let status = self.as_owner(program).args(before).arg(&self.dir).args(after).status().ctx(program)?;
            if !status.success() {
                return fail(format!("{program}: can't remove {}", self.dir.display()));
            }
        }
        std::fs::remove_dir(&self.dir).ctx(&self.dir)
    }

    fn required(&self, args: &[&str]) -> Result<String> {
        self.query(args)?
            .map_or_else(|| fail(format!("{} failed", args.join(" "))), Ok)
    }

    fn open_to_all(&self, open: bool) -> Result<()> {
        let mode = if open { 0o755 } else { 0o700 };
        std::fs::set_permissions(&self.dir, Permissions::from_mode(mode)).ctx(&self.dir)
    }

    /// Changes the root, with no network. Until the setuid bits a package or a script left are gone, and whatever
    /// others could write, only the owner can get into the root; if that fails it stays closed.
    fn apply(&self, args: &[&str]) -> Result<()> {
        self.open_to_all(false)?;
        let done = self.run(Net::Off, args);
        self.seal()?;
        done
    }

    /// Takes off setuid bits and others' write bits, then opens the root to everyone.
    fn seal(&self) -> Result<()> {
        let [gnupg, dev, proc] = ["gnupg", "root/dev", "root/proc"].map(|name| format!("{ARCHDIR}/{name}"));
        self.run(
            Net::Off,
            &[
                "find", ARCHDIR, "-mindepth", "1", "(", "-path", &gnupg, "-o", "-path", &dev, "-o", "-path", &proc, ")",
                "-prune", "-o", "!", "-type", "l", "-perm", "/6022", "-exec", "chmod", "ug-s,go-w", "{}", "+",
            ],
        )?;
        self.open_to_all(true)
    }
}
