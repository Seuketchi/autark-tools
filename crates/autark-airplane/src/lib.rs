//! Airplane mode: every radio (Wi-Fi, Bluetooth, mobile broadband, ...) soft-blocked, and later only the ones that were
//! on switched back. It needs no root: `/dev/rfkill` is writable by the person at the laptop.
//!
//! It can cut the only way into the machine, so two guards come with it, and [`Airplane::on`] enforces both for every
//! caller:
//!
//! - a session that looks remote ([`Airplane::remote`]) is refused until the caller confirms;
//! - a dead man's switch: a systemd user timer that puts the radios back after [`TRIAL_SECONDS`] is armed before
//!   anything is blocked, and only [`Airplane::keep`] stops it. No timer, no block. Blocks outlive a reboot and the timer
//!   does not, so [`Airplane::recover`] reverts such a trial at the next start: a program that shows airplane mode calls
//!   it as it comes up.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

mod remote;
mod timer;

pub use timer::{FileTimer, SystemdTimer, Timer};

/// How long airplane mode lasts unless it is kept.
pub const TRIAL_SECONDS: u64 = 120;

/// A radio as `/sys/class/rfkill` lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct Radio {
    pub index: u32,
    /// `wlan`, `bluetooth`, `wwan`, ...
    pub kind: String,
    /// `phy0`, `hci0`, ...: what stays the same across a reboot, unlike the index.
    pub name: String,
    pub soft_blocked: bool,
    pub hard_blocked: bool,
}

impl Radio {
    pub fn label(&self) -> &str {
        match self.kind.as_str() {
            "wlan" => "Wi-Fi",
            "bluetooth" => "Bluetooth",
            "wwan" => "Mobile broadband",
            other => other,
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct Status {
    pub on: bool,
    /// Seconds until an unkept airplane mode reverts.
    pub trial_left: Option<u64>,
}

/// What [`Airplane::on`] did.
#[derive(Debug, PartialEq)]
pub enum On {
    /// The radios are blocked and the revert is waiting: [`Airplane::keep`] stops it.
    Armed,
    /// Airplane mode was on already; nothing changed.
    Already,
}

#[derive(Debug)]
pub enum Error {
    /// Why this looks like a remote session.
    Remote(Vec<String>),
    NotOn,
    /// The revert could not be armed, so nothing was blocked.
    Timer(String),
    /// Radios that were on and are not there to switch back. What to restore is still saved.
    Missing(Vec<String>),
    Io(io::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Remote(why) => write!(f, "this looks like a remote session: {}", why.join("; ")),
            Error::NotOn => write!(f, "airplane mode is not on"),
            Error::Timer(why) => write!(f, "couldn't arm the revert, so nothing was switched off: {why}"),
            Error::Missing(names) => write!(f, "not there to switch back on: {}", names.join(", ")),
            Error::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Error::Io(error)
    }
}

/// What is saved while airplane mode is on.
#[derive(Clone)]
struct Saved {
    /// Set while the revert is still to be kept or run.
    trial: Option<Trial>,
    radios: Vec<Before>,
}

#[derive(Clone)]
struct Trial {
    name: String,
    /// Seconds since boot at which the timer is due.
    deadline: u64,
    boot: String,
}

/// A radio as airplane mode found it.
#[derive(Clone)]
struct Before {
    on: bool,
    kind: String,
    name: String,
}

impl Before {
    fn is(&self, radio: &Radio) -> bool {
        self.kind == radio.kind && self.name == radio.name
    }
}

/// The laptop, as the paths it is read and switched through, so that a test can stand in for all of it.
pub struct Airplane {
    /// `/sys`
    pub sys: PathBuf,
    /// `/proc`
    pub proc: PathBuf,
    /// `/dev/rfkill`
    pub device: PathBuf,
    /// `~/.local/state/autark`
    pub state: PathBuf,
    /// Whether `SSH_CONNECTION` is set.
    pub ssh: bool,
    pub timer: Box<dyn Timer>,
}

impl Airplane {
    /// This laptop. With `AUTARK_AIRPLANE_ROOT=<folder>` it is instead the fake one in that folder (`sys/`, `proc/`,
    /// `dev/rfkill`, `state/`, and a `timer` file in place of systemd), for tests and screenshots.
    pub fn system() -> io::Result<Airplane> {
        let ssh = std::env::var_os("SSH_CONNECTION").is_some_and(|value| !value.is_empty());
        if let Some(root) = std::env::var_os("AUTARK_AIRPLANE_ROOT").map(PathBuf::from) {
            return Ok(Airplane {
                sys: root.join("sys"),
                proc: root.join("proc"),
                device: root.join("dev/rfkill"),
                state: root.join("state"),
                ssh,
                timer: Box::new(FileTimer(root.join("timer"))),
            });
        }
        let home = std::env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME is not set"))?;
        Ok(Airplane {
            sys: "/sys".into(),
            proc: "/proc".into(),
            device: "/dev/rfkill".into(),
            // Not `XDG_STATE_HOME`: the timer runs with systemd's environment, and both must find the same file.
            state: PathBuf::from(home).join(".local/state/autark"),
            ssh,
            timer: Box::new(SystemdTimer::new()),
        })
    }

    /// Every radio, in the kernel's order.
    pub fn radios(&self) -> io::Result<Vec<Radio>> {
        let entries = match fs::read_dir(self.sys.join("class/rfkill")) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut radios = Vec::new();
        for entry in entries {
            let path = entry?.path();
            let index = path
                .file_name()
                .and_then(|name| name.to_str()?.strip_prefix("rfkill")?.parse().ok());
            let read = |file: &str| fs::read_to_string(path.join(file)).map(|text| text.trim().to_owned());
            // One that is unplugged while it is read is left out.
            if let (Some(index), Ok(kind), Ok(name), Ok(soft), Ok(hard)) =
                (index, read("type"), read("name"), read("soft"), read("hard"))
            {
                radios.push(Radio { index, kind, name, soft_blocked: soft == "1", hard_blocked: hard == "1" });
            }
        }
        radios.sort_by_key(|radio| radio.index);
        Ok(radios)
    }

    /// Why this looks like a session from afar, which switching the radios off would cut. Empty when it does not.
    pub fn remote(&self) -> Vec<String> {
        remote::reasons(self.ssh, &self.proc)
    }

    /// What turning airplane mode on takes away, to show before asking for a yes.
    pub fn drops(&self) -> String {
        let on: Vec<String> = self
            .radios()
            .unwrap_or_default()
            .iter()
            .filter(|radio| !radio.soft_blocked)
            .map(|radio| format!("{} ({})", radio.label(), radio.name))
            .collect();
        let radios = if on.is_empty() { "no radio that is on".to_owned() } else { on.join(", ") };
        format!(
            "Airplane mode switches off {radios}. Bluetooth keyboards, mice and headphones disconnect, and this laptop \
             leaves the tailnet unless it has a wired connection."
        )
    }

    pub fn status(&self) -> Result<Status, Error> {
        let saved = self.load()?;
        let trial = saved.as_ref().and_then(|saved| saved.trial.as_ref());
        let trial_left = match trial {
            Some(trial) => Some(trial.deadline.saturating_sub(self.uptime()?)),
            None => None,
        };
        Ok(Status { on: saved.is_some(), trial_left })
    }

    /// Saves which radios are on, arms the revert, and only then soft-blocks every radio. `confirmed` goes ahead with a
    /// session that looks remote.
    pub fn on(&self, confirmed: bool) -> Result<On, Error> {
        let _lock = self.lock()?;
        self.recover_locked()?;
        let old = self.load()?;
        let radios = self.radios()?;
        if old.is_some() && radios.iter().all(|radio| radio.soft_blocked) {
            return Ok(On::Already);
        }
        let why = self.remote();
        if !confirmed && !why.is_empty() {
            return Err(Error::Remote(why));
        }
        let mut device = self.open_device()?;

        // A radio that was on before an earlier `on`, or has been switched on since, comes back.
        let mut before = old.as_ref().map(|saved| saved.radios.clone()).unwrap_or_default();
        for radio in &radios {
            let on = !radio.soft_blocked;
            match before.iter_mut().find(|before| before.is(radio)) {
                Some(before) => before.on |= on,
                None => before.push(Before { on, kind: radio.kind.clone(), name: radio.name.clone() }),
            }
        }
        let trial = Trial {
            name: new_trial_name(),
            deadline: self.uptime()? + TRIAL_SECONDS,
            boot: self.boot(),
        };
        let saved = Saved { trial: Some(trial.clone()), radios: before };
        self.save(&saved)?;
        if let Err(error) = self.timer.arm(&trial.name, TRIAL_SECONDS) {
            match &old {
                Some(old) => self.save(old)?,
                None => self.forget()?,
            }
            return Err(Error::Timer(error.to_string()));
        }
        if let Some(earlier) = old.and_then(|old| old.trial) {
            self.timer.disarm(&earlier.name);
        }
        for radio in &radios {
            if let Err(error) = switch(&mut device, radio.index, true) {
                // Half on is not on: put it back now. If that fails too, the timer is still there to try.
                let _ = self.finish(&saved, true);
                return Err(error.into());
            }
        }
        Ok(On::Armed)
    }

    /// Switches back the radios that were on. Returns the names of any that are no longer there.
    pub fn off(&self) -> Result<Vec<String>, Error> {
        let _lock = self.lock()?;
        let saved = self.load()?.ok_or(Error::NotOn)?;
        self.finish(&saved, false)
    }

    /// Keeps airplane mode on: the revert is called off.
    pub fn keep(&self) -> Result<(), Error> {
        let _lock = self.lock()?;
        self.recover_locked()?;
        let mut saved = self.load()?.ok_or(Error::NotOn)?;
        if let Some(trial) = saved.trial.take() {
            self.save(&saved)?;
            self.timer.disarm(&trial.name);
        }
        Ok(())
    }

    /// What the timer runs: reverts `trial` if it is still waiting. False when it was kept, or has ended already.
    pub fn revert(&self, trial: &str) -> Result<bool, Error> {
        let _lock = self.lock()?;
        match self.load()? {
            Some(saved) if saved.trial.as_ref().is_some_and(|pending| pending.name == trial) => {
                self.finish(&saved, true)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Reverts a trial whose timer can no longer do it: the laptop has rebooted since, or it is past its time.
    pub fn recover(&self) -> Result<bool, Error> {
        let _lock = self.lock()?;
        self.recover_locked()
    }

    fn recover_locked(&self) -> Result<bool, Error> {
        let Some(saved) = self.load()? else { return Ok(false) };
        let Some(trial) = &saved.trial else { return Ok(false) };
        if trial.boot == self.boot() && self.uptime()? < trial.deadline {
            return Ok(false);
        }
        self.finish(&saved, true)?;
        Ok(true)
    }

    /// Ends airplane mode. The saved state and the timer go only once the radios are switched back; with `all`, a radio
    /// that is not there (yet) keeps both, so that the revert is tried again.
    fn finish(&self, saved: &Saved, all: bool) -> Result<Vec<String>, Error> {
        let radios = self.radios()?;
        let mut device = self.open_device()?;
        let known = |radio: &Radio| saved.radios.iter().any(|before| before.is(radio));
        let present = |before: &Before| radios.iter().any(|radio| before.is(radio));
        // A radio under a new name (a reloaded driver makes `phy1` of `phy0`) stands in for the one of its kind that went.
        for radio in &radios {
            let on = match saved.radios.iter().find(|before| before.is(radio)) {
                Some(before) => before.on,
                None => saved.radios.iter().any(|before| before.on && before.kind == radio.kind && !present(before)),
            };
            if on {
                switch(&mut device, radio.index, false)?;
            }
        }
        let missing: Vec<String> = saved
            .radios
            .iter()
            .filter(|before| before.on && !present(before))
            .filter(|before| !radios.iter().any(|radio| radio.kind == before.kind && !known(radio)))
            .map(|before| before.name.clone())
            .collect();
        if all && !missing.is_empty() {
            return Err(Error::Missing(missing));
        }
        self.forget()?;
        if let Some(trial) = &saved.trial {
            self.timer.disarm(&trial.name);
        }
        Ok(missing)
    }

    fn open_device(&self) -> io::Result<File> {
        OpenOptions::new()
            .append(true)
            .open(&self.device)
            .map_err(|error| context(error, &self.device))
    }

    /// Seconds since boot, asleep or not.
    fn uptime(&self) -> io::Result<u64> {
        let path = self.proc.join("uptime");
        let text = fs::read_to_string(&path).map_err(|error| context(error, &path))?;
        text.split(['.', ' '])
            .next()
            .and_then(|seconds| seconds.parse().ok())
            .ok_or_else(|| context(io::ErrorKind::InvalidData.into(), &path))
    }

    fn boot(&self) -> String {
        fs::read_to_string(self.proc.join("sys/kernel/random/boot_id"))
            .unwrap_or_default()
            .trim()
            .to_owned()
    }

    /// Held by everything that changes something, so the timer's revert and a `keep` don't run into each other.
    fn lock(&self) -> io::Result<File> {
        fs::create_dir_all(&self.state)?;
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.state.join("airplane.lock"))?;
        file.lock()?;
        Ok(file)
    }

    /// The state file: a `trial <name> <deadline> <boot>` line while one is waiting, and `radio <on|off> <kind> <name>`
    /// for each radio.
    fn load(&self) -> io::Result<Option<Saved>> {
        let path = self.state.join("airplane");
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(context(error, &path)),
        };
        let mut saved = Saved { trial: None, radios: Vec::new() };
        for line in text.lines() {
            let fields: Vec<&str> = line.splitn(4, ' ').collect();
            match fields[..] {
                ["trial", name, deadline, boot] if deadline.parse::<u64>().is_ok() => {
                    saved.trial = Some(Trial {
                        name: name.to_owned(),
                        deadline: deadline.parse().unwrap_or_default(),
                        boot: boot.to_owned(),
                    });
                }
                ["radio", on @ ("on" | "off"), kind, name] => {
                    saved.radios.push(Before { on: on == "on", kind: kind.to_owned(), name: name.to_owned() });
                }
                _ => return Err(context(io::ErrorKind::InvalidData.into(), &path)),
            }
        }
        Ok(Some(saved))
    }

    /// On disk before anything relies on it: whole, or not at all.
    fn save(&self, saved: &Saved) -> io::Result<()> {
        let mut text = String::new();
        if let Some(trial) = &saved.trial {
            text += &format!("trial {} {} {}\n", trial.name, trial.deadline, trial.boot);
        }
        for radio in &saved.radios {
            let on = if radio.on { "on" } else { "off" };
            text += &format!("radio {on} {} {}\n", radio.kind, radio.name);
        }
        let new = self.state.join("airplane.new");
        let mut file = File::create(&new)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&new, self.state.join("airplane"))?;
        File::open(&self.state)?.sync_all()
    }

    fn forget(&self) -> io::Result<()> {
        fs::remove_file(self.state.join("airplane"))
    }
}

/// Soft-blocks or unblocks one radio, as `rfkill` does: one 8-byte event.
fn switch(device: &mut File, index: u32, blocked: bool) -> io::Result<()> {
    // struct rfkill_event { __u32 idx; __u8 type; __u8 op; __u8 soft; __u8 hard; }, op RFKILL_OP_CHANGE = 2.
    let mut event = [0u8; 8];
    event[..4].copy_from_slice(&index.to_ne_bytes());
    event[5] = 2;
    event[6] = u8::from(blocked);
    device.write_all(&event)
}

fn new_trial_name() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    format!("{}-{}", std::process::id(), now.as_nanos())
}

fn context(error: io::Error, path: &Path) -> io::Error {
    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}
