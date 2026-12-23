//! Airplane mode: every radio (Wi-Fi, Bluetooth, mobile broadband, ...) soft-blocked, and later only the ones that were
//! on switched back. It needs no root: `/dev/rfkill` is writable by the person at the laptop.
//!
//! It can cut the only way into the machine, so two guards come with it, and [`Airplane::on`] enforces both for every
//! caller:
//!
//! - a session from afar ([`Airplane::remote`]) is refused until the caller confirms;
//! - a dead man's switch: a systemd user timer that puts the radios back after [`TRIAL_SECONDS`] is armed before
//!   anything is blocked, and only [`Airplane::keep`] stops it. No timer, no block. Blocks outlive a reboot and the timer
//!   does not, so the login unit must be enabled and the user must linger, or the timer refuses to arm;
//!   [`Airplane::recover`] then reverts such a trial at the next start.
//!
//! A radio only counts as switched once sysfs says so. One that is not there, or does not switch, stays saved and is
//! tried again.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod remote;
mod rfkill;
mod timer;

pub use rfkill::{DevRfkill, FakeRfkill, Rfkill};
pub use timer::{FileTimer, SystemdTimer, Timer};

/// What is pending when the state can't say which radios and none is there yet.
const EVERY_RADIO: &str = "every radio";

/// How long airplane mode lasts unless it is kept.
pub const TRIAL_SECONDS: u64 = 120;

/// What a window asks before the radios go off: what goes ([`Airplane::drops`]), who that cuts off if this looks like a
/// session from afar ([`Airplane::remote`]), and that they come back unless kept.
pub fn question(drops: &str, why: &[String]) -> String {
    let mut asked = drops.to_owned();
    if !why.is_empty() {
        asked += &format!("\n\nThis looks like a remote session, so you will be cut off:\n• {}", why.join("\n• "));
    }
    let minutes = TRIAL_SECONDS / 60;
    asked + &format!("\n\nThe radios come back in {minutes} minutes unless you keep airplane mode on.")
}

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
        label(&self.kind)
    }
}

fn label(kind: &str) -> &str {
    match kind {
        "wlan" => "Wi-Fi",
        "bluetooth" => "Bluetooth",
        "wwan" => "Mobile broadband",
        other => other,
    }
}

#[derive(Debug, PartialEq)]
pub struct Status {
    pub on: bool,
    /// Seconds until an unkept airplane mode reverts.
    pub trial_left: Option<u64>,
    /// Radios still to be switched back after airplane mode ended: not there yet, or they would not switch.
    pub pending: Vec<String>,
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
    NoRadios,
    /// A radio asked to be forgotten that is not waiting to be switched back on.
    NotWaiting(String),
    /// The revert could not be armed, so nothing was blocked.
    Timer(String),
    /// Radios that were on and are not there to switch back. What to restore is still saved.
    Missing(Vec<String>),
    /// Radios that did not switch when told to.
    Stuck(Vec<String>),
    Io(io::Error),
}

impl Error {
    /// The message with a capital and a full stop, as a window shows it. One that ends with a command to run gets no
    /// stop, which would be copied with it.
    pub fn sentence(&self) -> String {
        let why = self.to_string();
        let mut chars = why.chars();
        let first = chars.next().into_iter().flat_map(char::to_uppercase);
        let mut out: String = first.chain(chars).collect();
        // Every command in these messages follows "Run: " and ends them.
        if !out.ends_with(['.', '!', '?']) && !out.contains("Run: ") {
            out.push('.');
        }
        out
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Remote(why) => write!(f, "this looks like a remote session: {}", why.join("; ")),
            Error::NotOn => write!(f, "airplane mode is not on"),
            Error::NoRadios => write!(f, "there is no radio to switch off"),
            Error::NotWaiting(name) => write!(f, "{name} is not waiting to be switched back on"),
            Error::Timer(why) => write!(f, "couldn't arm the revert, so nothing was switched off: {why}"),
            Error::Missing(names) => write!(f, "not there to switch back on: {}", names.join(", ")),
            Error::Stuck(names) => write!(f, "did not switch: {}", names.join(", ")),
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
    /// Airplane mode is over, and the radios still marked on are to be switched back.
    restoring: bool,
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
    pub device: Box<dyn Rfkill>,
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
                device: Box::new(FakeRfkill { device: root.join("dev/rfkill"), sys: root.join("sys") }),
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
            device: Box::new(DevRfkill("/dev/rfkill".into())),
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

    /// The sessions coming in from afar, which switching the radios off would cut. Empty when there are none.
    pub fn remote(&self) -> Vec<String> {
        remote::connections(self.ssh, &self.proc).incoming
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
        let mut drops = format!(
            "Airplane mode switches off {radios}. Bluetooth keyboards, mice and headphones disconnect, and this laptop \
             leaves the tailnet unless it has a wired connection."
        );
        if remote::connections(self.ssh, &self.proc).outgoing {
            drops += " Connections to tailnet peers will drop.";
        }
        drops
    }

    pub fn status(&self) -> Result<Status, Error> {
        let Some(saved) = self.load()? else {
            return Ok(Status { on: false, trial_left: None, pending: Vec::new() });
        };
        if saved.restoring {
            let mut pending: Vec<String> =
                saved.radios.iter().filter(|radio| radio.on).map(|radio| radio.name.clone()).collect();
            if saved.radios.is_empty() {
                pending.push(EVERY_RADIO.to_owned());
            }
            return Ok(Status { on: false, trial_left: None, pending });
        }
        let trial_left = match &saved.trial {
            Some(trial) => Some(trial.deadline.saturating_sub(self.uptime()?)),
            None => None,
        };
        Ok(Status { on: true, trial_left, pending: Vec::new() })
    }

    /// Saves which radios are on, arms the revert, and only then soft-blocks every radio. `confirmed` goes ahead with a
    /// session from afar.
    pub fn on(&self, confirmed: bool) -> Result<On, Error> {
        let _lock = self.lock()?;
        self.recover_what_can_be()?;
        let old = self.load()?;
        let radios = self.radios()?;
        if radios.is_empty() {
            return Err(Error::NoRadios);
        }
        if old.as_ref().is_some_and(|old| !old.restoring) && radios.iter().all(|radio| radio.soft_blocked) {
            return Ok(On::Already);
        }
        let why = self.remote();
        if !confirmed && !why.is_empty() {
            return Err(Error::Remote(why));
        }
        let mut device = self.device.open()?;

        // A radio that was on before an earlier `on`, is still to be switched back, or has been switched on since, comes back.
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
        let saved = Saved { restoring: false, trial: Some(trial.clone()), radios: before };
        // The new timer first, then the state that names it, and only then the earlier one goes. A save can fail after the
        // state is in place, so both timers stay then: whichever the state on disk names has its own.
        self.timer.arm(&trial.name, TRIAL_SECONDS).map_err(|error| Error::Timer(error.to_string()))?;
        self.save(&saved)?;
        if let Some(earlier) = old.and_then(|old| old.trial) {
            self.timer.disarm(&earlier.name);
        }
        for radio in &radios {
            if let Err(error) = switch(device.as_mut(), radio.index, true) {
                // Half on is not on: put it back now. If that fails too, the timer is still there to try.
                let _ = self.finish(&saved, true);
                return Err(error.into());
            }
        }
        let still_on: Vec<String> = self
            .radios()?
            .into_iter()
            .filter(|now| !now.soft_blocked && radios.iter().any(|radio| radio.index == now.index))
            .map(|radio| radio.name)
            .collect();
        if !still_on.is_empty() {
            let _ = self.finish(&saved, true);
            return Err(Error::Stuck(still_on));
        }
        Ok(On::Armed)
    }

    /// Switches back the radios that were on. Returns the names of any that are not there: they stay saved, and are
    /// switched back when they are.
    pub fn off(&self) -> Result<Vec<String>, Error> {
        let _lock = self.lock()?;
        let saved = self.load()?.ok_or(Error::NotOn)?;
        self.finish(&saved, false)
    }

    /// Keeps airplane mode on: the revert is called off.
    pub fn keep(&self) -> Result<(), Error> {
        let _lock = self.lock()?;
        self.recover_what_can_be()?;
        let mut saved = self.load()?.filter(|saved| !saved.restoring).ok_or(Error::NotOn)?;
        if let Some(trial) = saved.trial.take() {
            self.save(&saved)?;
            self.timer.disarm(&trial.name);
        }
        Ok(())
    }

    /// What the timer runs: reverts `trial` if it is still waiting, or tries the radios that are still to be switched
    /// back. False when there is nothing left to do.
    pub fn revert(&self, trial: &str) -> Result<bool, Error> {
        let _lock = self.lock()?;
        match self.load()? {
            Some(saved) if saved.restoring || saved.trial.as_ref().is_some_and(|pending| pending.name == trial) => {
                self.finish(&saved, true)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Reverts a trial whose timer can no longer do it (the laptop has rebooted since, or it is past its time), and tries
    /// the radios that are still to be switched back.
    pub fn recover(&self) -> Result<bool, Error> {
        let _lock = self.lock()?;
        self.recover_locked()
    }

    /// A radio that is waited for, with what it is: `Wi-Fi (phy0)`.
    pub fn waiting_label(&self, name: &str) -> String {
        let saved = self.load().ok().flatten();
        match saved.and_then(|saved| saved.radios.into_iter().find(|radio| radio.name == name)) {
            Some(radio) => format!("{} ({name})", label(&radio.kind)),
            None => name.to_owned(),
        }
    }

    /// Stops waiting for a radio that is not coming back. False when it is not one that is waited for.
    pub fn forget_radio(&self, name: &str) -> Result<bool, Error> {
        let _lock = self.lock()?;
        let Some(mut saved) = self.load()?.filter(|saved| saved.restoring) else { return Ok(false) };
        // With no radio saved, what is waited for is "every radio", and stopping is all there is to do.
        let mut found = saved.radios.is_empty() && name == EVERY_RADIO;
        for radio in saved.radios.iter_mut().filter(|radio| radio.on && radio.name == name) {
            radio.on = false;
            found = true;
        }
        if !found {
            return Ok(false);
        }
        if saved.radios.iter().any(|radio| radio.on) {
            self.save(&saved)?;
        } else {
            self.forget()?;
            if let Some(trial) = &saved.trial {
                self.timer.disarm(&trial.name);
            }
        }
        Ok(true)
    }

    /// Gives up on every radio that is waited for.
    pub fn stop_waiting(&self) -> Result<(), Error> {
        for name in self.status()?.pending {
            self.forget_radio(&name)?;
        }
        Ok(())
    }

    /// Returns once a radio in `names` is there or the radios change, and after `longest` at the latest. It holds no
    /// lock: for a retry that has nothing to do until then.
    pub fn wait_for_radios(&self, names: &[String], longest: Duration, step: Duration) {
        let present = || -> Vec<String> {
            self.radios().unwrap_or_default().into_iter().map(|radio| radio.name).collect()
        };
        let (before, from) = (present(), Instant::now());
        loop {
            let now = present();
            let left = longest.saturating_sub(from.elapsed());
            if left.is_zero() || now != before || now.iter().any(|name| names.contains(name)) {
                return;
            }
            std::thread::sleep(step.min(left));
        }
    }

    fn recover_locked(&self) -> Result<bool, Error> {
        let Some(saved) = self.load()? else { return Ok(false) };
        let due = match &saved.trial {
            _ if saved.restoring => true,
            Some(trial) => trial.boot != self.boot() || self.uptime()? >= trial.deadline,
            None => false,
        };
        if due {
            self.finish(&saved, true)?;
        }
        Ok(due)
    }

    /// For `on` and `keep`, which a radio that is not back yet must not stand in the way of.
    fn recover_what_can_be(&self) -> Result<(), Error> {
        match self.recover_locked() {
            Err(Error::Missing(_) | Error::Stuck(_)) => Ok(()),
            result => result.map(drop),
        }
    }

    /// Ends airplane mode. The state and the timer go once every radio that was on is on again; until then only those
    /// still off stay marked. Returns the ones that are not there, which with `all` is an error, so that it is retried.
    fn finish(&self, saved: &Saved, all: bool) -> Result<Vec<String>, Error> {
        // A state that can't be read, before any radio has registered: not done until there is one to switch on.
        if saved.radios.is_empty() {
            let every = vec![EVERY_RADIO.to_owned()];
            return if all { Err(Error::Missing(every)) } else { Ok(every) };
        }
        let radios = self.radios()?;
        let mut device = self.device.open()?;
        let known = |radio: &Radio| saved.radios.iter().any(|before| before.is(radio));
        // Each saved radio to bring back, with the radios that stand for it now. One under a new name (a reloaded driver
        // makes `phy1` of `phy0`) stands in for the one of its kind that went.
        let wanted: Vec<(usize, Vec<u32>)> = saved
            .radios
            .iter()
            .enumerate()
            .filter(|(_, before)| before.on)
            .map(|(at, before)| {
                let mut now: Vec<&Radio> = radios.iter().filter(|radio| before.is(radio)).collect();
                if now.is_empty() {
                    now = radios.iter().filter(|radio| radio.kind == before.kind && !known(radio)).collect();
                }
                (at, now.iter().map(|radio| radio.index).collect())
            })
            .collect();
        for index in wanted.iter().flat_map(|(_, indices)| indices) {
            switch(device.as_mut(), *index, false)?;
        }

        // Only what sysfs shows as on is done.
        let after = self.radios()?;
        let (mut missing, mut stuck, mut left) = (Vec::new(), Vec::new(), Vec::new());
        for (at, indices) in &wanted {
            let now: Vec<&Radio> = after.iter().filter(|radio| indices.contains(&radio.index)).collect();
            if now.is_empty() {
                missing.push(saved.radios[*at].name.clone());
            } else if now.iter().any(|radio| radio.soft_blocked) {
                let off = now.iter().filter(|radio| radio.soft_blocked);
                stuck.extend(off.map(|radio| radio.name.clone()));
            } else {
                continue;
            }
            left.push(*at);
        }
        if left.is_empty() {
            self.forget()?;
            if let Some(trial) = &saved.trial {
                self.timer.disarm(&trial.name);
            }
        } else {
            let mut rest = saved.clone();
            rest.restoring = true;
            for (at, radio) in rest.radios.iter_mut().enumerate() {
                radio.on = left.contains(&at);
            }
            self.save(&rest)?;
        }
        if !stuck.is_empty() {
            return Err(Error::Stuck(stuck));
        }
        if all && !missing.is_empty() {
            return Err(Error::Missing(missing));
        }
        Ok(missing)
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

    /// The state file: a `restoring` line once airplane mode is over, a `trial <name> <deadline> <boot>` line while one
    /// is waiting, and `radio <on|off> <kind> <name>` for each radio. One that can't be understood counts as every radio
    /// to be switched on: better that than a laptop left without them.
    fn load(&self) -> io::Result<Option<Saved>> {
        let path = self.state.join("airplane");
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) if error.kind() == io::ErrorKind::InvalidData => String::new(),
            Err(error) => return Err(context(error, &path)),
        };
        match parse(&text) {
            Some(saved) => Ok(Some(saved)),
            None => {
                let radios = self.radios()?;
                let radios = radios.into_iter().map(|radio| Before { on: true, kind: radio.kind, name: radio.name });
                Ok(Some(Saved { restoring: true, trial: None, radios: radios.collect() }))
            }
        }
    }

    /// On disk before anything relies on it: whole, or not at all.
    fn save(&self, saved: &Saved) -> io::Result<()> {
        let mut text = String::new();
        if saved.restoring {
            text += "restoring\n";
        }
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

/// None when the state file is not one that `save` wrote.
fn parse(text: &str) -> Option<Saved> {
    let mut saved = Saved { restoring: false, trial: None, radios: Vec::new() };
    for line in text.lines() {
        let fields: Vec<&str> = line.splitn(4, ' ').collect();
        match fields[..] {
            ["restoring"] => saved.restoring = true,
            ["trial", name, deadline, boot] => {
                saved.trial = Some(Trial {
                    name: name.to_owned(),
                    deadline: deadline.parse().ok()?,
                    boot: boot.to_owned(),
                });
            }
            ["radio", on @ ("on" | "off"), kind, name] => {
                saved.radios.push(Before { on: on == "on", kind: kind.to_owned(), name: name.to_owned() });
            }
            _ => return None,
        }
    }
    (!saved.radios.is_empty()).then_some(saved)
}

/// Soft-blocks or unblocks one radio, as `rfkill` does: one 8-byte event.
fn switch(device: &mut dyn Write, index: u32, blocked: bool) -> io::Result<()> {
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
