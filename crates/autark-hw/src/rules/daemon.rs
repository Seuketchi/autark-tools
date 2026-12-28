//! `autark-hw rules`: the automations, carried out. It reads the machine, asks the engine what to change, and does it:
//! Cooler Boost and the CPU's power limit are held through the root helper, the keyboard goes dark through logind and
//! its RGB controller, and background work is slowed through the user's systemd.
//!
//! It steps every 5 seconds and on every change. The helper's holds are renewed only in a step, after the settings have
//! been read, so that a change made by hand is seen first. Before sleep and on the way out it puts everything back, and
//! a call that fails is made again at each step. What the helper doesn't keep (the keyboard, the slices) is also written
//! down until it has been put back, for the next start to do after a crash or an exit that could not.
//!
//! How each rule stands is in [`state_file`], rewritten at every step: a file older than 15 seconds means no daemon is
//! running. It is removed on the way out.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime};

use autark_common::changes::Changes;
use autark_hw::kbd_light::{self, Effect, Setting};
use autark_hw::rules::config::Config;
use autark_hw::rules::engine::{Action, Engine, Readings};
use autark_hw::rules::{Rule, state_file};
use futures_util::{FutureExt, StreamExt};

const COOLER_BOOST: &str = "/sys/devices/platform/msi-ec/cooler_boost";
/// The CPU's long-term power limit, in microwatts: two ways to it, and the lower one wins.
const POWER_LIMITS: [&str; 2] = [
    "/sys/class/powercap/intel-rapl:0/constraint_0_power_limit_uw",
    "/sys/class/powercap/intel-rapl-mmio:0/constraint_0_power_limit_uw",
];
/// Where background work runs: the session's, and the agent kitchen's.
const SLICES: [&str; 2] = ["background.slice", "kitchen.slice"];
/// The share of the processor a slowed slice gets; everyone else has 100.
const SLOW_WEIGHT: u64 = 20;
/// Only a slice that uses this much gets a memory ceiling: holding a small one down gains nothing.
const CEILING_FROM: u64 = 1 << 30;
/// How long a ceiling stays. A slice held at one counts towards the very pressure that slowed it, so left there the rule
/// could keep itself on; the smaller share of the processor stays for as long as the rule does.
const CEILING_FOR: Duration = Duration::from_secs(3 * 60);
/// How long after the helper was last told of a hold it is told again. Its lease is 120 seconds.
const RENEW: Duration = Duration::from_secs(40);
/// How long the laptop may take to go to sleep and to say that it has woken up; the clock stands still while it sleeps.
/// After this no word of waking is coming (logind was restarted, say).
const SLEEPING: Duration = Duration::from_secs(30);
/// How long after a rule's action failed it is tried again.
const RETRY: Duration = Duration::from_secs(60);

/// What a user unit's cgroup is held to, and uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Slice {
    weight: u64,
    memory_high: u64,
    memory_current: u64,
}

/// What the daemon asks of the rest of the system. The tests stand in for it.
trait Outside {
    /// Whether the root helper is installed.
    async fn helper_installed(&mut self) -> bool;
    async fn hold(&mut self, path: &str, value: &str) -> Result<(), String>;
    async fn release(&mut self, path: &str) -> Result<(), String>;
    /// Ends a hold without writing anything.
    async fn forget(&mut self, path: &str) -> Result<(), String>;
    /// logind's way to an LED, which needs no root.
    async fn set_brightness(&mut self, led: &str, level: u32) -> Result<(), String>;
    /// Sends `setting` to the keyboard's RGB controller.
    fn set_light(&mut self, setting: &Setting) -> Result<(), String>;
    /// `None` for a unit that isn't active.
    async fn slice(&mut self, unit: &str) -> Option<Slice>;
    async fn set_slice(&mut self, unit: &str, weight: u64, memory_high: Option<u64>) -> Result<(), String>;
}

/// Where the daemon reads and writes.
struct Files {
    sys: PathBuf,
    proc: PathBuf,
    dev: PathBuf,
    /// `$XDG_RUNTIME_DIR`.
    runtime: PathBuf,
    /// `automations.toml`, the person's first.
    config: Vec<PathBuf>,
    /// `keyboard-light.toml`, the RGB light as it was last chosen.
    light: Option<PathBuf>,
}

/// What was changed that the helper doesn't keep: what to put back.
#[derive(Debug, Default, PartialEq, Eq)]
struct Changed {
    /// The backlight LED that was darkened, and the level it was at.
    backlight: Option<(String, u32)>,
    /// Whether the RGB light was switched off.
    light: bool,
    /// Each slowed unit, with the CPU weight it had, and the memory ceiling it had while it is held at another.
    slices: Vec<(String, u64, Option<u64>)>,
}

struct Daemon<O> {
    outside: O,
    files: Files,
    engine: Engine,
    /// What the helper holds for this daemon: at what value, and when it was last told.
    held: BTreeMap<&'static str, (String, Instant)>,
    /// Holds on settings changed by hand that the helper has not ended yet, with what each was held at.
    letting_go: BTreeMap<&'static str, String>,
    changed: Changed,
    /// Whether the keyboard is meant to be dark. What was switched off is put back while it isn't.
    dark: bool,
    /// Since when background work is meant to be slowed.
    slowed: Option<Instant>,
    /// The rules whose last action failed, when and why.
    failed: BTreeMap<Rule, (Instant, String)>,
}

impl<O: Outside> Daemon<O> {
    fn new(outside: O, files: Files) -> Self {
        Self {
            outside,
            files,
            engine: Engine::new(),
            held: BTreeMap::new(),
            letting_go: BTreeMap::new(),
            changed: Changed::default(),
            dark: false,
            slowed: None,
            failed: BTreeMap::new(),
        }
    }

    /// Reads the machine, does what the engine says, renews what is held and writes how the rules stand. `unix` is `now`
    /// on the wall clock.
    async fn step(&mut self, now: Instant, unix: u64, locked: bool, idle: bool) {
        let config = Config::load_from(&self.files.config);
        self.failed.retain(|_, (at, _)| now.duration_since(*at) < RETRY);
        // What did not work before is tried again, before anything new is done.
        self.put_back(now).await;
        let readings = self.readings(locked, idle).await;
        for action in self.engine.step(now, &config, &readings) {
            self.carry_out(now, action).await;
        }
        // Only here, where the settings have just been read: a change by hand has been seen and let go of above.
        for (path, (value, told)) in self.held.clone() {
            if now.duration_since(told) < RENEW {
                continue;
            }
            match self.outside.hold(path, &value).await {
                Ok(()) => {
                    self.held.insert(path, (value, now));
                }
                Err(why) => {
                    let rule = if path == COOLER_BOOST { Rule::Boost } else { Rule::Cooler };
                    self.fail(now, rule, why);
                }
            }
        }
        let text = self.engine.state(now, unix).to_text();
        save(&state_file(&self.files.runtime), &text);
    }

    /// Puts everything back, as before sleep. The next step starts afresh.
    async fn release(&mut self) {
        let now = Instant::now();
        for action in self.engine.release() {
            self.carry_out(now, action).await;
        }
        self.put_back(now).await;
    }

    /// Puts back whatever is still changed though nothing wants it changed: a call that failed is made again.
    async fn put_back(&mut self, now: Instant) {
        for path in self.letting_go.keys().copied().collect::<Vec<_>>() {
            self.end_hold(path).await;
        }
        if !self.dark {
            self.relight(now).await;
        }
        match self.slowed {
            None => self.unslow().await,
            Some(since) if now.duration_since(since) >= CEILING_FOR => self.lift_ceilings().await,
            Some(_) => {}
        }
    }

    /// Puts everything back and takes the state file away, on the way out.
    async fn stop(&mut self) {
        self.release().await;
        let _ = std::fs::remove_file(state_file(&self.files.runtime));
    }

    /// Puts back what a daemon that died had changed. Its holds are the helper's to end.
    async fn recover(&mut self) {
        self.changed = Changed::from_text(&std::fs::read_to_string(self.undo_file()).unwrap_or_default());
        self.put_back(Instant::now()).await;
    }

    async fn readings(&mut self, locked: bool, idle: bool) -> Readings {
        let temperature = package_temperature(&self.files.sys);
        let cooler_boost = text(&self.sys(COOLER_BOOST)).map(|state| state == "on");
        let cpu_cap = POWER_LIMITS
            .iter()
            .filter_map(|limit| text(&self.sys(limit))?.parse::<u64>().ok())
            .min()
            .map(|microwatts| u32::try_from((microwatts + 500_000) / 1_000_000).unwrap_or(u32::MAX));

        let mut unavailable = Vec::new();
        let mut cannot = |rule, why: &str| unavailable.push((rule, why.to_owned()));
        if cooler_boost.is_none() {
            cannot(Rule::Boost, "This laptop has no Cooler Boost");
        }
        if cpu_cap.is_none() {
            cannot(Rule::Cooler, "This processor’s power limit can’t be changed here");
        }
        let helper = self.outside.helper_installed().await;
        for rule in [Rule::Boost, Rule::Cooler] {
            if temperature.is_none() {
                cannot(rule, "No processor temperature sensor");
            }
            if !helper {
                cannot(rule, "The hardware helper isn’t installed");
            }
        }
        if self.backlight().is_none() && self.light().is_none() {
            cannot(Rule::KeyboardIdle, "This keyboard’s light can’t be switched off here");
        }
        unavailable.extend(self.failed.iter().map(|(rule, (_, why))| (*rule, why.clone())));

        Readings {
            temperature,
            plugged_in: plugged_in(&self.files.sys),
            locked,
            idle,
            pressure: pressure(&self.files.proc),
            cooler_boost,
            cpu_cap,
            keyboard_dark: self.backlight().map(|(_, level)| level == 0),
            unavailable,
        }
    }

    async fn carry_out(&mut self, now: Instant, action: Action) {
        match action {
            Action::CoolerBoost(true) => self.hold(now, Rule::Boost, COOLER_BOOST, "on".to_owned()).await,
            Action::CoolerBoost(false) => self.give_back(COOLER_BOOST).await,
            Action::CpuCap(Some(watts)) => {
                for path in POWER_LIMITS {
                    if self.sys(path).exists() {
                        let microwatts = (u64::from(watts) * 1_000_000).to_string();
                        self.hold(now, Rule::Cooler, path, microwatts).await;
                    }
                }
            }
            Action::CpuCap(None) => {
                for path in POWER_LIMITS {
                    self.give_back(path).await;
                }
            }
            Action::KeyboardDark(true) => {
                self.dark = true;
                self.darken(now).await;
            }
            Action::KeyboardDark(false) => {
                self.dark = false;
                self.relight(now).await;
            }
            Action::SlowBackground(true) => {
                self.slowed = Some(now);
                self.slow(now).await;
            }
            Action::SlowBackground(false) => {
                self.slowed = None;
                self.unslow().await;
            }
            Action::LetGo(Rule::Boost) => self.let_go(COOLER_BOOST).await,
            Action::LetGo(Rule::Cooler) => {
                for path in POWER_LIMITS {
                    self.let_go(path).await;
                }
            }
            Action::LetGo(Rule::KeyboardIdle) => {
                // The backlight is theirs now. The RGB light they could not have switched on themselves.
                self.dark = false;
                self.changed.backlight = None;
                self.restore_light(now);
                self.save_changed();
            }
            // Neither is ever changed by hand as far as the engine can tell.
            Action::LetGo(Rule::Background | Rule::Memory) => {}
        }
    }

    fn fail(&mut self, now: Instant, rule: Rule, why: String) {
        eprintln!("hardware: rules: {}: {why}", rule.key());
        self.failed.insert(rule, (now, why));
    }

    async fn hold(&mut self, now: Instant, rule: Rule, path: &'static str, value: String) {
        match self.outside.hold(path, &value).await {
            Ok(()) => {
                self.letting_go.remove(path);
                self.held.insert(path, (value, now));
            }
            Err(why) => self.fail(now, rule, why),
        }
    }

    /// Ends a hold by putting back what was there before it.
    async fn give_back(&mut self, path: &'static str) {
        if self.held.remove(path).is_some()
            && let Err(why) = self.outside.release(path).await
        {
            // The lease runs out by itself, and the helper puts it back then.
            eprintln!("hardware: rules: releasing {path}: {why}");
        }
    }

    /// Ends a hold on a setting the person has changed, without writing over their choice.
    async fn let_go(&mut self, path: &'static str) {
        if let Some((value, _)) = self.held.remove(path) {
            self.letting_go.insert(path, value);
            self.end_hold(path).await;
        }
    }

    /// Has the helper end a hold that is let go of. Until that works it is tried at each step: the helper would write
    /// the old value back when the hold runs out. A path that reads what was held is not one they changed: that one is
    /// given back.
    async fn end_hold(&mut self, path: &'static str) {
        let Some(value) = self.letting_go.get(path) else {
            return;
        };
        let ended = if text(&self.sys(path)).as_ref() == Some(value) {
            self.outside.release(path).await
        } else {
            self.outside.forget(path).await
        };
        match ended {
            Ok(()) => {
                self.letting_go.remove(path);
            }
            Err(why) => eprintln!("hardware: rules: letting go of {path}: {why}"),
        }
    }

    async fn darken(&mut self, now: Instant) {
        if let Some((led, level)) = self.backlight() {
            self.changed.backlight.get_or_insert((led.clone(), level));
            self.save_changed();
            if let Err(why) = self.outside.set_brightness(&led, 0).await {
                self.fail(now, Rule::KeyboardIdle, why);
            }
        }
        if let Some(saved) = self.light() {
            self.changed.light = true;
            self.save_changed();
            let off = Setting {
                effect: Effect::Off,
                ..saved
            };
            if let Err(why) = self.outside.set_light(&off) {
                self.fail(now, Rule::KeyboardIdle, why);
            }
        }
    }

    /// Puts back what `darken` switched off. Each is written down until that has worked.
    async fn relight(&mut self, now: Instant) {
        if self.changed.backlight.is_none() && !self.changed.light {
            return;
        }
        if let Some((led, level)) = self.changed.backlight.clone() {
            let lit = text(&self.files.sys.join("class/leds").join(&led).join("brightness"));
            // Lit since: whoever did that chose the level.
            if lit.is_some_and(|lit| lit != "0") {
                self.changed.backlight = None;
            } else {
                match self.outside.set_brightness(&led, level).await {
                    Ok(()) => self.changed.backlight = None,
                    Err(why) => self.fail(now, Rule::KeyboardIdle, why),
                }
            }
        }
        self.restore_light(now);
        self.save_changed();
    }

    /// Sets the RGB light as it was last chosen, if it was switched off here.
    fn restore_light(&mut self, now: Instant) {
        if self.changed.light
            && let Some(saved) = self.light()
        {
            match self.outside.set_light(&saved) {
                Ok(()) => self.changed.light = false,
                Err(why) => self.fail(now, Rule::KeyboardIdle, why),
            }
        }
    }

    async fn slow(&mut self, now: Instant) {
        for unit in SLICES {
            let Some(was) = self.outside.slice(unit).await else {
                continue;
            };
            // Held to what it uses now: it can't grow, and little of what it has is taken from it.
            let ceiling = (was.memory_current >= CEILING_FROM).then(|| was.memory_current.min(was.memory_high));
            let at = match self.changed.slices.iter().position(|(slowed, ..)| slowed == unit) {
                Some(at) => at,
                None => {
                    self.changed.slices.push((unit.to_owned(), was.weight, None));
                    self.changed.slices.len() - 1
                }
            };
            if ceiling.is_some() {
                self.changed.slices[at].2.get_or_insert(was.memory_high);
            }
            self.save_changed();
            if let Err(why) = self.outside.set_slice(unit, SLOW_WEIGHT, ceiling).await {
                self.fail(now, Rule::Background, why);
            }
        }
    }

    /// Gives slowed units their memory ceilings back, and leaves them the smaller share of the processor.
    async fn lift_ceilings(&mut self) {
        for at in 0..self.changed.slices.len() {
            let (unit, _, Some(high)) = self.changed.slices[at].clone() else {
                continue;
            };
            match self.outside.set_slice(&unit, SLOW_WEIGHT, Some(high)).await {
                Ok(()) => {
                    self.changed.slices[at].2 = None;
                    self.save_changed();
                }
                Err(why) => eprintln!("hardware: rules: giving {unit} its memory back: {why}"),
            }
        }
    }

    /// Gives slowed units back what they had. Each is written down until that has worked.
    async fn unslow(&mut self) {
        for (unit, weight, memory_high) in self.changed.slices.clone() {
            match self.outside.set_slice(&unit, weight, memory_high).await {
                Ok(()) => {
                    self.changed.slices.retain(|(slowed, ..)| *slowed != unit);
                    self.save_changed();
                }
                Err(why) => eprintln!("hardware: rules: giving {unit} back: {why}"),
            }
        }
    }

    /// Where `path`, which starts `/sys/` as the helper takes it, is on this machine or a test's.
    fn sys(&self, path: &str) -> PathBuf {
        self.files.sys.join(path.trim_start_matches("/sys/"))
    }

    /// The keyboard backlight the kernel offers, and its level.
    fn backlight(&self) -> Option<(String, u32)> {
        std::fs::read_dir(self.files.sys.join("class/leds"))
            .ok()?
            .flatten()
            .find_map(|led| {
                let name = led.file_name().into_string().ok()?;
                let level = text(&led.path().join("brightness"))?.parse().ok()?;
                name.contains("kbd").then_some((name, level))
            })
    }

    /// The RGB light as it was last chosen, on a machine that has one. Without the choice it is left alone: there would
    /// be nothing to put back.
    fn light(&self) -> Option<Setting> {
        kbd_light::find(&self.files.sys, &self.files.dev)?;
        kbd_light::load(self.files.light.as_deref()?)
    }

    fn undo_file(&self) -> PathBuf {
        state_file(&self.files.runtime).with_extension("undo")
    }

    fn save_changed(&self) {
        let text = self.changed.to_text();
        if text.is_empty() {
            let _ = std::fs::remove_file(self.undo_file());
        } else {
            save(&self.undo_file(), &text);
        }
    }
}

impl Changed {
    /// A line for each thing: `backlight <led> <level>`, `light`, `slice <unit> <weight> <memory high, or ->`.
    fn to_text(&self) -> String {
        let backlight = self.backlight.iter().map(|(led, level)| format!("backlight {led} {level}\n"));
        let light = self.light.then(|| "light\n".to_owned());
        let slices = self
            .slices
            .iter()
            .map(|(unit, weight, high)| {
                let high = high.map_or("-".to_owned(), |high| high.to_string());
                format!("slice {unit} {weight} {high}\n")
            });
        backlight.chain(light).chain(slices).collect()
    }

    fn from_text(text: &str) -> Self {
        let mut changed = Self::default();
        for line in text.lines() {
            match line.split(' ').collect::<Vec<_>>()[..] {
                ["backlight", led, level] => {
                    changed.backlight = level.parse().ok().map(|level| (led.to_owned(), level));
                }
                ["light"] => changed.light = true,
                ["slice", unit, weight, high] => {
                    if let Ok(weight) = weight.parse() {
                        changed.slices.push((unit.to_owned(), weight, high.parse().ok()));
                    }
                }
                _ => {}
            }
        }
        changed
    }
}

/// Whether the laptop still counts as going to sleep or asleep, by the word that came at `since`.
fn still_asleep(since: Option<Instant>, now: Instant) -> bool {
    since.is_some_and(|since| now.duration_since(since) < SLEEPING)
}

/// What `answer` says, or `None` if it takes longer than `limit`: zbus fills its cache of properties with a call that
/// its own time limit doesn't cover.
async fn within<T>(limit: Duration, answer: impl Future<Output = T>) -> Option<T> {
    match futures_util::future::select(std::pin::pin!(answer), async_io::Timer::after(limit)).await {
        futures_util::future::Either::Left((value, _)) => Some(value),
        futures_util::future::Either::Right(_) => None,
    }
}

fn save(file: &Path, text: &str) {
    let written = file
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| autark_common::files::write_atomically(file, text.as_bytes()));
    if let Err(error) = written {
        eprintln!("hardware: rules: {}: {error}", file.display());
    }
}

fn text(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_owned())
}

/// The processor package's temperature, in degrees.
fn package_temperature(sys: &Path) -> Option<f64> {
    std::fs::read_dir(sys.join("class/hwmon"))
        .ok()?
        .flatten()
        .map(|chip| chip.path())
        .filter(|chip| text(&chip.join("name")).as_deref() == Some("coretemp"))
        .find_map(|chip| {
            let label = |n| text(&chip.join(format!("temp{n}_label")));
            let n = (1..=64).find(|&n| label(n).as_deref() == Some("Package id 0"))?;
            text(&chip.join(format!("temp{n}_input")))?.parse::<f64>().ok()
        })
        .map(|millidegrees| millidegrees / 1000.0)
}

/// Whether a charger is in; a machine that lists none is always plugged in.
fn plugged_in(sys: &Path) -> bool {
    let chargers: Vec<PathBuf> = std::fs::read_dir(sys.join("class/power_supply"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|supply| supply.path())
        .filter(|supply| text(&supply.join("type")).as_deref() == Some("Mains"))
        .collect();
    chargers.is_empty()
        || chargers
            .iter()
            .any(|charger| text(&charger.join("online")).as_deref() == Some("1"))
}

/// `some avg10` of the whole machine's memory pressure.
fn pressure(proc: &Path) -> Option<f64> {
    text(&proc.join("pressure/memory"))?
        .lines()
        .find_map(|line| line.strip_prefix("some avg10="))?
        .split(' ')
        .next()?
        .parse()
        .ok()
}

/// How often the machine is read while nothing else happens.
const TICK: Duration = Duration::from_secs(5);
/// How long the bus may take over a call; zbus itself would wait for ever.
const ANSWER: Duration = Duration::from_secs(5);
/// How often it is looked whether the helper is installed: root may install it while the daemon runs.
const LOOK_FOR_HELPER: Duration = Duration::from_secs(60);

#[zbus::proxy(
    interface = "org.autark.Hardware1",
    default_service = "org.autark.Hardware1",
    default_path = "/org/autark/Hardware1"
)]
trait Helper {
    fn hold(&self, path: &str, value: &str) -> zbus::Result<()>;
    fn release(&self, path: &str) -> zbus::Result<()>;
    fn forget(&self, path: &str) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait Manager {
    fn get_session(&self, session_id: &str) -> zbus::Result<zbus::OwnedObjectPath>;
    fn inhibit(&self, what: &str, who: &str, why: &str, mode: &str) -> zbus::Result<zbus::OwnedFd>;
    #[zbus(signal)]
    fn prepare_for_sleep(&self, start: bool) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.Session",
    default_service = "org.freedesktop.login1"
)]
trait Session {
    fn set_brightness(&self, subsystem: &str, name: &str, brightness: u32) -> zbus::Result<()>;
    #[zbus(property)]
    fn locked_hint(&self) -> zbus::Result<bool>;
}

#[zbus::proxy(
    interface = "org.freedesktop.UPower",
    default_service = "org.freedesktop.UPower",
    default_path = "/org/freedesktop/UPower"
)]
trait UPower {
    #[zbus(property)]
    fn on_battery(&self) -> zbus::Result<bool>;
}

/// The user's systemd, on the session bus.
#[zbus::proxy(
    interface = "org.freedesktop.systemd1.Manager",
    default_service = "org.freedesktop.systemd1",
    default_path = "/org/freedesktop/systemd1"
)]
trait Systemd {
    fn get_unit(&self, name: &str) -> zbus::Result<zbus::OwnedObjectPath>;
    fn set_unit_properties(
        &self,
        name: &str,
        runtime: bool,
        properties: &[(&str, zbus::Variant<'_>)],
    ) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.systemd1.Slice",
    default_service = "org.freedesktop.systemd1"
)]
trait SliceUnit {
    #[zbus(property, name = "CPUWeight")]
    fn cpu_weight(&self) -> zbus::Result<u64>;
    #[zbus(property)]
    fn memory_high(&self) -> zbus::Result<u64>;
    #[zbus(property)]
    fn memory_current(&self) -> zbus::Result<u64>;
}

#[zbus::proxy(
    interface = "org.freedesktop.systemd1.Unit",
    default_service = "org.freedesktop.systemd1"
)]
trait Unit {
    #[zbus(property)]
    fn active_state(&self) -> zbus::Result<String>;
}

/// What a refused call says, without the D-Bus error name in front.
fn said(error: zbus::Error) -> String {
    match error {
        zbus::Error::MethodError(_, Some(why), _) => why,
        error => error.to_string(),
    }
}

/// This machine.
struct Real {
    system: zbus::Connection,
    session: SessionProxy<'static>,
    systemd: zbus::Connection,
    /// Whether the helper was there, and when that was looked up.
    helper: Option<(Instant, bool)>,
}

impl Real {
    async fn helper(&self) -> Result<HelperProxy<'_>, String> {
        HelperProxy::new(&self.system).await.map_err(said)
    }
}

impl Outside for Real {
    async fn helper_installed(&mut self) -> bool {
        if let Some((at, there)) = self.helper
            && at.elapsed() < LOOK_FOR_HELPER
        {
            return there;
        }
        let names = async {
            let bus = zbus::fdo::DBusProxy::new(&self.system).await?;
            bus.list_activatable_names().await.map_err(zbus::Error::from)
        };
        let there = match names.await {
            Ok(names) => names.iter().any(|name| name.as_str() == "org.autark.Hardware1"),
            Err(error) => {
                eprintln!("hardware: rules: looking for the helper: {error}");
                false
            }
        };
        self.helper = Some((Instant::now(), there));
        there
    }

    async fn hold(&mut self, path: &str, value: &str) -> Result<(), String> {
        self.helper().await?.hold(path, value).await.map_err(said)
    }

    async fn release(&mut self, path: &str) -> Result<(), String> {
        self.helper().await?.release(path).await.map_err(said)
    }

    async fn forget(&mut self, path: &str) -> Result<(), String> {
        self.helper().await?.forget(path).await.map_err(said)
    }

    async fn set_brightness(&mut self, led: &str, level: u32) -> Result<(), String> {
        self.session
            .set_brightness("leds", led, level)
            .await
            .map_err(said)
    }

    fn set_light(&mut self, setting: &Setting) -> Result<(), String> {
        let node = kbd_light::find(Path::new("/sys"), Path::new("/dev")).ok_or("no keyboard light")?;
        kbd_light::Hidraw::open(&node)
            .and_then(|mut keyboard| kbd_light::apply(&mut keyboard, setting))
            .map_err(|error| error.to_string())
    }

    async fn slice(&mut self, unit: &str) -> Option<Slice> {
        let read = async {
            let path = SystemdProxy::new(&self.systemd).await?.get_unit(unit).await?;
            // systemd says nothing when these change, so they are asked for each time.
            let state = UnitProxy::builder(&self.systemd)
                .path(path.clone())
                .cache_properties(zbus::proxy::CacheProperties::No)
                .build()
                .await?;
            if state.active_state().await? != "active" {
                return zbus::Result::Ok(None);
            }
            let slice = SliceUnitProxy::builder(&self.systemd)
                .path(path)
                .cache_properties(zbus::proxy::CacheProperties::No)
                .build()
                .await?;
            zbus::Result::Ok(Some(Slice {
                weight: slice.cpu_weight().await?,
                memory_high: slice.memory_high().await?,
                memory_current: slice.memory_current().await?,
            }))
        };
        // A unit that isn't loaded has nothing to slow.
        read.await.ok().flatten()
    }

    async fn set_slice(&mut self, unit: &str, weight: u64, memory_high: Option<u64>) -> Result<(), String> {
        let set = async {
            let mut properties = vec![("CPUWeight", zbus::Variant::from(weight))];
            properties.extend(memory_high.map(|high| ("MemoryHigh", zbus::Variant::from(high))));
            SystemdProxy::new(&self.systemd)
                .await?
                .set_unit_properties(unit, true, &properties)
                .await
        };
        set.await.map_err(said)
    }
}

/// The compositor's `ext-idle-notify`: whether nothing has been typed or moved for a while.
mod idle {
    use std::os::fd::{AsFd, OwnedFd};
    use std::time::Duration;

    use async_io::Async;
    use wayland_client::protocol::{wl_registry, wl_seat};
    use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};
    use wayland_protocols::ext::idle_notify::v1::client::{
        ext_idle_notification_v1, ext_idle_notifier_v1,
    };

    #[derive(Default)]
    struct State {
        seat: Option<wl_seat::WlSeat>,
        notifier: Option<ext_idle_notifier_v1::ExtIdleNotifierV1>,
        idle: bool,
    }

    pub struct Idle {
        connection: Connection,
        queue: EventQueue<State>,
        handle: QueueHandle<State>,
        state: State,
        fd: Async<OwnedFd>,
        notification: Option<(Duration, ext_idle_notification_v1::ExtIdleNotificationV1)>,
    }

    impl Idle {
        pub fn connect() -> Result<Self, String> {
            let failed = |error: &dyn std::fmt::Display| format!("Wayland: {error}");
            let connection = Connection::connect_to_env().map_err(|error| failed(&error))?;
            let mut queue = connection.new_event_queue();
            let handle = queue.handle();
            connection.display().get_registry(&handle, ());
            let mut state = State::default();
            queue
                .roundtrip(&mut state)
                .map_err(|error| failed(&error))?;
            if state.notifier.is_none() || state.seat.is_none() {
                return Err("the compositor doesn't offer ext-idle-notify".to_owned());
            }
            let fd = connection
                .as_fd()
                .try_clone_to_owned()
                .and_then(Async::new_nonblocking)
                .map_err(|error| failed(&error))?;
            Ok(Self {
                connection,
                queue,
                handle,
                state,
                fd,
                notification: None,
            })
        }

        /// Counts as idle after `after` without input. The same time again changes nothing.
        pub fn after(&mut self, after: Duration) {
            if self.notification.as_ref().is_some_and(|(had, _)| *had == after) {
                return;
            }
            if let Some((_, old)) = self.notification.take() {
                old.destroy();
            }
            self.state.idle = false;
            if let (Some(notifier), Some(seat)) = (&self.state.notifier, &self.state.seat) {
                let milliseconds = u32::try_from(after.as_millis()).unwrap_or(u32::MAX);
                let notification =
                    notifier.get_idle_notification(milliseconds, seat, &self.handle, ());
                self.notification = Some((after, notification));
            }
        }

        /// Whether no one is there, as far as the compositor has said.
        pub fn away(&self) -> bool {
            self.state.idle
        }

        /// Waits until that changes.
        pub async fn changed(&mut self) -> Result<(), String> {
            let failed = |error: &dyn std::fmt::Display| format!("Wayland: {error}");
            let was = self.state.idle;
            while self.state.idle == was {
                self.queue
                    .dispatch_pending(&mut self.state)
                    .map_err(|error| failed(&error))?;
                if self.state.idle != was {
                    break;
                }
                self.connection.flush().map_err(|error| failed(&error))?;
                let Some(guard) = self.queue.prepare_read() else {
                    continue;
                };
                self.fd.readable().await.map_err(|error| failed(&error))?;
                match guard.read() {
                    Ok(_) => {}
                    Err(wayland_client::backend::WaylandError::Io(error))
                        if error.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(error) => return Err(failed(&error)),
                }
            }
            Ok(())
        }
    }

    impl Dispatch<wl_registry::WlRegistry, ()> for State {
        fn event(
            state: &mut Self,
            registry: &wl_registry::WlRegistry,
            event: wl_registry::Event,
            _: &(),
            _: &Connection,
            handle: &QueueHandle<Self>,
        ) {
            if let wl_registry::Event::Global {
                name, interface, ..
            } = event
            {
                match interface.as_str() {
                    "wl_seat" if state.seat.is_none() => {
                        state.seat = Some(registry.bind(name, 1, handle, ()));
                    }
                    "ext_idle_notifier_v1" => {
                        state.notifier = Some(registry.bind(name, 1, handle, ()));
                    }
                    _ => {}
                }
            }
        }
    }

    impl Dispatch<ext_idle_notification_v1::ExtIdleNotificationV1, ()> for State {
        fn event(
            state: &mut Self,
            _: &ext_idle_notification_v1::ExtIdleNotificationV1,
            event: ext_idle_notification_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            match event {
                ext_idle_notification_v1::Event::Idled => state.idle = true,
                ext_idle_notification_v1::Event::Resumed => state.idle = false,
                _ => {}
            }
        }
    }

    wayland_client::delegate_noop!(State: ignore wl_seat::WlSeat);
    wayland_client::delegate_noop!(State: ext_idle_notifier_v1::ExtIdleNotifierV1);
}

/// Why the machine is looked at again.
enum Wake {
    /// Time has passed, or something that is read at each step has changed.
    Look,
    /// Going to sleep, or awake again.
    Sleep(bool),
    Idle(Result<(), String>),
    Stop,
}

async fn idle_changed(idle: Option<&mut idle::Idle>) -> Result<(), String> {
    match idle {
        Some(idle) => idle.changed().await,
        None => std::future::pending().await,
    }
}

async fn inhibit(manager: &ManagerProxy<'_>) -> Option<zbus::OwnedFd> {
    manager
        .inhibit("sleep", "autark-hw", "Put the fans and lights back before sleep", "delay")
        .await
        .inspect_err(|error| eprintln!("hardware: rules: not holding the sleep delay: {error}"))
        .ok()
}

async fn daemon() -> Result<(), String> {
    // Listened for first, so that a stop while starting still puts things back.
    let mut signals = async_signal::Signals::new([
        async_signal::Signal::Term,
        async_signal::Signal::Int,
        async_signal::Signal::Hup,
    ])
    .map_err(|error| format!("signals: {error}"))?;
    let mut signals = StreamExt::fuse(&mut signals);
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR isn't set")?;
    let bus = |error: zbus::Error| format!("D-Bus: {error}");
    let system = zbus::connection::Builder::system()
        .method_timeout(ANSWER)
        .build()
        .await
        .map_err(bus)?;
    let systemd = zbus::connection::Builder::session()
        .method_timeout(ANSWER)
        .build()
        .await
        .map_err(bus)?;
    let manager = ManagerProxy::new(&system).await.map_err(bus)?;
    let session = SessionProxy::builder(&system)
        .path(manager.get_session("auto").await.map_err(bus)?)
        .build()
        .await
        .map_err(bus)?;

    let mut locks = session.receive_locked_hint_changed().await.fuse();
    let mut sleeps = manager.receive_prepare_for_sleep().await.map_err(bus)?.fuse();
    // The charger is read from /sys at each step; UPower only says when to take one.
    let mut chargers = match UPowerProxy::new(&system).await {
        Ok(upower) => upower.receive_on_battery_changed().await.map(drop).boxed_local(),
        Err(_) => futures_util::stream::pending().boxed_local(),
    }
    .fuse();
    let mut changes = match Changes::config("automations") {
        Ok(changes) => futures_util::stream::unfold(changes, |mut changes| async move {
            changes.next().await.ok().map(|()| ((), changes))
        })
        .boxed_local(),
        Err(error) => {
            eprintln!("hardware: rules: not watching automations.toml: {error}");
            futures_util::stream::pending().boxed_local()
        }
    }
    .fuse();
    let mut ticks = StreamExt::fuse(async_io::Timer::interval(TICK));
    let mut idle = idle::Idle::connect()
        .inspect_err(|why| eprintln!("hardware: rules: only a lock counts as away: {why}"))
        .ok();

    let outside = Real {
        system: system.clone(),
        session: session.clone(),
        systemd,
        helper: None,
    };
    let files = Files {
        sys: "/sys".into(),
        proc: "/proc".into(),
        dev: "/dev".into(),
        runtime: runtime.into(),
        config: autark_common::config::paths("automations"),
        light: kbd_light::config_path(),
    };
    let mut daemon = Daemon::new(outside, files);
    daemon.recover().await;

    let mut delay = inhibit(&manager).await;
    // When the word came that the laptop is going to sleep.
    let mut since = None;
    loop {
        if since.is_some() && !still_asleep(since, Instant::now()) {
            since = None;
            delay = inhibit(&manager).await;
        }
        if since.is_none() {
            if let Some(idle) = idle.as_mut() {
                let minutes = Config::load_from(&daemon.files.config).idle_minutes;
                idle.after(Duration::from_secs(u64::from(minutes) * 60));
            }
            let away = idle.as_ref().is_some_and(idle::Idle::away);
            let locked = within(ANSWER, session.locked_hint()).await.and_then(Result::ok).unwrap_or(false);
            let unix = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_or(0, |since| since.as_secs());
            daemon.step(Instant::now(), unix, locked, away).await;
        }
        let wake = {
            let mut person = std::pin::pin!(FutureExt::fuse(idle_changed(idle.as_mut())));
            futures_util::select! {
                _ = ticks.next() => Wake::Look,
                _ = locks.next() => Wake::Look,
                _ = chargers.next() => Wake::Look,
                _ = changes.next() => Wake::Look,
                signal = sleeps.next() => match signal.as_ref().and_then(|signal| signal.args().ok()) {
                    Some(args) => Wake::Sleep(args.start),
                    None => Wake::Look,
                },
                idle = person => Wake::Idle(idle),
                _ = signals.next() => Wake::Stop,
            }
        };
        match wake {
            Wake::Look => {}
            Wake::Sleep(true) => {
                daemon.release().await;
                since = Some(Instant::now());
                // Sleep may go ahead once everything is back.
                delay = None;
            }
            Wake::Sleep(false) => {
                since = None;
                delay = inhibit(&manager).await;
            }
            Wake::Idle(Ok(())) => {}
            Wake::Idle(Err(why)) => {
                eprintln!("hardware: rules: only a lock counts as away: {why}");
                idle = None;
            }
            Wake::Stop => break,
        }
    }
    daemon.stop().await;
    drop(delay);
    Ok(())
}

pub fn run() -> ExitCode {
    match async_io::block_on(daemon()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("hardware: rules: {why}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use autark_hw::rules::{State, Status};
    use futures_util::future::{Either, select};

    use super::*;

    /// Runs `work` for ten seconds at the most: a test that waits for what never comes fails, and holds up nothing behind it.
    fn block_on<T>(work: impl Future<Output = T>) -> T {
        async_io::block_on(async {
            let limit = async_io::Timer::after(Duration::from_secs(10));
            match select(std::pin::pin!(work), limit).await {
                Either::Left((value, _)) => value,
                Either::Right(_) => panic!("still waiting after 10 seconds"),
            }
        })
    }

    const UNIX: u64 = 1_766_934_000;
    const WATTS_120: &str = "120000000";

    fn file(sys: &Path, path: &str) -> PathBuf {
        sys.join(path.trim_start_matches("/sys/"))
    }

    fn put(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap().trim().to_owned()
    }

    /// The last part of a helper path that tells them apart.
    fn short(path: &str) -> &str {
        match path {
            COOLER_BOOST => "boost",
            path if path.contains("-mmio") => "mmio",
            _ => "msr",
        }
    }

    /// The root helper, logind, the keyboard and systemd, stood in for on a fake `/sys`.
    struct Fake {
        sys: PathBuf,
        installed: bool,
        /// Each hold: what was there before, and what it's held at.
        holds: BTreeMap<String, (String, String)>,
        slices: BTreeMap<String, Slice>,
        /// What was asked, in order.
        said: Vec<String>,
        sent: Vec<Setting>,
        /// The calls that fail: `hold mmio`, say.
        refuses: BTreeSet<&'static str>,
    }

    impl Fake {
        fn ask(&mut self, what: String) -> Result<(), String> {
            let refused = self.refuses.iter().any(|no| what.starts_with(no));
            self.said.push(what);
            if refused { Err("refused".to_owned()) } else { Ok(()) }
        }
    }

    impl Outside for Fake {
        async fn helper_installed(&mut self) -> bool {
            self.installed
        }

        async fn hold(&mut self, path: &str, value: &str) -> Result<(), String> {
            let file = file(&self.sys, path);
            if self.holds.get(path).is_some_and(|hold| hold.1 == value) {
                return self.ask(format!("renew {}", short(path)));
            }
            self.ask(format!("hold {} {value}", short(path)))?;
            let prior = self.holds.get(path).map_or_else(|| read(&file), |hold| hold.0.clone());
            if path != COOLER_BOOST {
                let watts = |text: &str| text.parse::<u64>().unwrap();
                assert!(watts(value) <= watts(&prior), "the helper refuses more power than before");
            }
            put(&file, value);
            self.holds.insert(path.to_owned(), (prior, value.to_owned()));
            Ok(())
        }

        async fn release(&mut self, path: &str) -> Result<(), String> {
            self.ask(format!("release {}", short(path)))?;
            if let Some((prior, _)) = self.holds.remove(path) {
                put(&file(&self.sys, path), &prior);
            }
            Ok(())
        }

        async fn forget(&mut self, path: &str) -> Result<(), String> {
            self.ask(format!("forget {}", short(path)))?;
            let now = read(&file(&self.sys, path));
            if self.holds.get(path).is_some_and(|hold| hold.1 == now) {
                return Err("the setting still reads what was held".to_owned());
            }
            self.holds.remove(path);
            Ok(())
        }

        async fn set_brightness(&mut self, led: &str, level: u32) -> Result<(), String> {
            self.ask(format!("brightness {level}"))?;
            put(&self.sys.join("class/leds").join(led).join("brightness"), &level.to_string());
            Ok(())
        }

        fn set_light(&mut self, setting: &Setting) -> Result<(), String> {
            self.ask(format!("light {}", setting.effect.name()))?;
            self.sent.push(*setting);
            Ok(())
        }

        async fn slice(&mut self, unit: &str) -> Option<Slice> {
            self.slices.get(unit).copied()
        }

        async fn set_slice(&mut self, unit: &str, weight: u64, memory_high: Option<u64>) -> Result<(), String> {
            let high = memory_high.map_or("-".to_owned(), |high| high.to_string());
            self.ask(format!("slice {unit} {weight} {high}"))?;
            let slice = self.slices.get_mut(unit).unwrap();
            (slice.weight, slice.memory_high) = (weight, memory_high.unwrap_or(slice.memory_high));
            Ok(())
        }
    }

    const LED: &str = "msiacpi::kbd_backlight";

    /// The daemon on a fake laptop: cool, on the charger, in use.
    struct Rig {
        daemon: Daemon<Fake>,
        root: PathBuf,
        start: Instant,
        seconds: u64,
        locked: bool,
        idle: bool,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    impl Rig {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("autark-hw-rules-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let sys = root.join("sys");
            put(&sys.join("class/hwmon/hwmon3/name"), "coretemp\n");
            put(&sys.join("class/hwmon/hwmon3/temp1_label"), "Package id 0\n");
            put(&sys.join("class/hwmon/hwmon3/temp1_input"), "60000\n");
            put(&sys.join("class/hwmon/hwmon3/temp2_label"), "Core 0\n");
            put(&sys.join("class/hwmon/hwmon3/temp2_input"), "99000\n");
            put(&sys.join("class/power_supply/ADP1/type"), "Mains\n");
            put(&sys.join("class/power_supply/ADP1/online"), "1\n");
            put(&sys.join("class/power_supply/BAT1/type"), "Battery\n");
            put(&file(&sys, COOLER_BOOST), "off\n");
            for limit in POWER_LIMITS {
                put(&file(&sys, limit), "120000000\n");
            }
            put(&sys.join("class/leds").join(LED).join("brightness"), "2\n");
            put(&sys.join("class/leds").join(LED).join("max_brightness"), "3\n");
            put(&sys.join("class/hidraw/hidraw0/device/uevent"), "HID_ID=0003:00001462:00001601\n");
            put(&root.join("proc/pressure/memory"), "some avg10=0.00 avg60=0.00 avg300=0.00 total=0\n");
            let light = root.join("keyboard-light.toml");
            kbd_light::save(&light, &saved_light()).unwrap();
            // Only the rule under test is switched on by each test.
            put(&root.join("automations.toml"), "boost = false\ncooler = false\nkeyboard_idle = false\nbackground = false\n");
            let daemon = Daemon::new(Self::fake(&root), Self::files(&root));
            Self {
                daemon,
                root,
                start: Instant::now(),
                seconds: 0,
                locked: false,
                idle: false,
            }
        }

        fn fake(root: &Path) -> Fake {
            let slice = Slice { weight: u64::MAX, memory_high: u64::MAX, memory_current: 1 << 30 };
            Fake {
                sys: root.join("sys"),
                installed: true,
                holds: BTreeMap::new(),
                slices: SLICES.map(|unit| (unit.to_owned(), slice)).into(),
                said: Vec::new(),
                sent: Vec::new(),
                refuses: BTreeSet::new(),
            }
        }

        fn files(root: &Path) -> Files {
            Files {
                sys: root.join("sys"),
                proc: root.join("proc"),
                dev: root.join("dev"),
                runtime: root.join("run"),
                config: vec![root.join("automations.toml")],
                light: Some(root.join("keyboard-light.toml")),
            }
        }

        fn on(&self, rules: &str) {
            let mut text = String::new();
            for rule in ["boost", "cooler", "keyboard_idle", "background"] {
                text += &format!("{rule} = {}\n", rules.split(' ').any(|on| on == rule));
            }
            put(&self.root.join("automations.toml"), &text);
        }

        fn sys(&self, path: &str) -> PathBuf {
            file(&self.root.join("sys"), path)
        }

        fn temperature(&self, degrees: u32) {
            put(&self.sys("class/hwmon/hwmon3/temp1_input"), &format!("{}\n", degrees * 1000));
        }

        fn led(&self) -> String {
            read(&self.sys("class/leds").join(LED).join("brightness"))
        }

        fn pressure(&self, some: u32) {
            put(&self.root.join("proc/pressure/memory"), &format!("some avg10={some}.00 avg60=0.00 avg300=0.00 total=0\n"));
        }

        fn said(&mut self) -> Vec<String> {
            std::mem::take(&mut self.daemon.outside.said)
        }

        /// One step, 5 seconds after the last, and what it asked for.
        fn step(&mut self) -> Vec<String> {
            self.seconds += 5;
            let now = self.start + Duration::from_secs(self.seconds);
            block_on(self.daemon.step(now, UNIX + self.seconds, self.locked, self.idle));
            self.said()
        }

        fn run(&mut self, seconds: u64) -> Vec<String> {
            (0..seconds / 5).flat_map(|_| self.step()).collect()
        }

        fn status(&self, rule: Rule) -> Status {
            let text = std::fs::read_to_string(state_file(&self.root.join("run"))).unwrap();
            State::from_text(&text).0[&rule].clone()
        }

        /// Cooler Boost on and held.
        fn boosting(name: &str) -> Self {
            let mut rig = Self::new(name);
            rig.on("boost");
            rig.temperature(92);
            rig.run(35);
            assert_eq!(read(&rig.sys(COOLER_BOOST)), "on");
            rig
        }
    }

    fn saved_light() -> Setting {
        Setting {
            effect: Effect::Breathing,
            speed: 30,
            ..Setting::default()
        }
    }

    #[test]
    fn a_hot_processor_has_cooler_boost_held_renewed_every_40_seconds_and_released_when_cool() {
        let mut rig = Rig::new("boost");
        rig.on("boost");
        rig.temperature(92);
        let said = rig.run(35);
        assert_eq!(said.iter().filter(|call| *call == "hold boost on").count(), 1, "{said:?}");
        // Every 40 seconds: the lease is 120.
        assert_eq!(rig.run(35), Vec::<String>::new());
        assert_eq!(rig.run(80), ["renew boost", "renew boost"]);
        assert_eq!(rig.status(Rule::Boost), Status::On { since: UNIX + 35 });
        rig.temperature(60);
        let said = rig.run(240);
        assert_eq!(said.last().unwrap(), "release boost");
        assert_eq!(read(&rig.sys(COOLER_BOOST)), "off");
        assert_eq!(rig.step(), Vec::<String>::new());
        assert_eq!(rig.status(Rule::Boost), Status::Waiting);
    }

    #[test]
    fn cooler_boost_turned_off_by_hand_is_forgotten_not_released() {
        let mut rig = Rig::boosting("boost-hand");
        put(&rig.sys(COOLER_BOOST), "off");
        assert_eq!(rig.step(), ["forget boost"]);
        assert_eq!(rig.run(60), Vec::<String>::new());
        assert_eq!(rig.status(Rule::Boost), Status::Paused);
        assert!(rig.daemon.outside.holds.is_empty());
    }

    #[test]
    fn cooler_boost_already_on_by_hand_is_not_held() {
        let mut rig = Rig::new("boost-theirs");
        rig.on("boost");
        put(&rig.sys(COOLER_BOOST), "on");
        rig.temperature(92);
        assert_eq!(rig.run(60), Vec::<String>::new());
        assert_eq!(rig.status(Rule::Boost), Status::Paused);
    }

    #[test]
    fn the_cpu_limit_is_held_on_both_paths_and_given_back() {
        let mut rig = Rig::new("cap");
        rig.on("cooler");
        assert_eq!(rig.step()[..2], ["hold msr 45000000", "hold mmio 45000000"]);
        assert_eq!(rig.run(35), Vec::<String>::new());
        assert_eq!(rig.step(), ["renew mmio", "renew msr"]);
        rig.temperature(95);
        let said = rig.run(65);
        assert!(said.contains(&"hold mmio 35000000".to_owned()), "{said:?}");
        rig.on("");
        assert_eq!(rig.step(), ["release msr", "release mmio"]);
        assert_eq!(read(&rig.sys(POWER_LIMITS[0])), WATTS_120);
    }

    #[test]
    fn a_limit_changed_by_hand_stays_and_the_other_path_goes_back() {
        let mut rig = Rig::new("cap-hand");
        rig.on("cooler");
        rig.run(10);
        put(&rig.sys(POWER_LIMITS[1]), "30000000");
        assert_eq!(rig.step(), ["release msr", "forget mmio"]);
        assert_eq!(read(&rig.sys(POWER_LIMITS[0])), WATTS_120);
        assert_eq!(read(&rig.sys(POWER_LIMITS[1])), "30000000");
        assert_eq!(rig.run(30), Vec::<String>::new());
        assert_eq!(rig.status(Rule::Cooler), Status::Paused);
    }

    #[test]
    fn without_the_helper_its_two_rules_say_so_and_the_others_run() {
        let mut rig = Rig::new("no-helper");
        rig.daemon.outside.installed = false;
        rig.on("boost cooler keyboard_idle");
        rig.temperature(95);
        rig.locked = true;
        let said = rig.run(60);
        assert_eq!(said, ["brightness 0", "light off"]);
        let why = Status::Unavailable("The hardware helper isn’t installed".to_owned());
        assert_eq!(rig.status(Rule::Boost), why);
        assert_eq!(rig.status(Rule::Cooler), why);
    }

    #[test]
    fn what_the_machine_lacks_is_said_too() {
        let mut rig = Rig::new("lacks");
        std::fs::remove_file(rig.sys(COOLER_BOOST)).unwrap();
        for limit in POWER_LIMITS {
            std::fs::remove_file(rig.sys(limit)).unwrap();
        }
        rig.on("boost cooler");
        assert_eq!(rig.step(), Vec::<String>::new());
        assert_eq!(rig.status(Rule::Boost), Status::Unavailable("This laptop has no Cooler Boost".to_owned()));
        assert_eq!(
            rig.status(Rule::Cooler),
            Status::Unavailable("This processor’s power limit can’t be changed here".to_owned())
        );

        let mut rig = Rig::new("no-sensor");
        std::fs::remove_file(rig.sys("class/hwmon/hwmon3/name")).unwrap();
        rig.on("boost cooler");
        rig.step();
        let why = Status::Unavailable("No processor temperature sensor".to_owned());
        assert_eq!(rig.status(Rule::Boost), why);
        assert_eq!(rig.status(Rule::Cooler), why);
    }

    #[test]
    fn a_refused_limit_is_undone_said_and_tried_again_a_minute_later() {
        let mut rig = Rig::new("refused");
        rig.daemon.outside.refuses.insert("hold mmio");
        rig.on("cooler");
        assert_eq!(rig.step(), ["hold msr 45000000", "hold mmio 45000000"]);
        // The limit still reads what it was, so there is nothing to put back where the hold failed.
        assert_eq!(rig.step(), ["release msr"]);
        assert_eq!(rig.status(Rule::Cooler), Status::Unavailable("refused".to_owned()));
        assert_eq!(read(&rig.sys(POWER_LIMITS[0])), WATTS_120);
        assert_eq!(rig.run(50), Vec::<String>::new());
        rig.daemon.outside.refuses.clear();
        assert_eq!(rig.run(10)[..2], ["hold msr 45000000", "hold mmio 45000000"]);
    }

    #[test]
    fn a_renewal_that_fails_is_said() {
        let mut rig = Rig::boosting("renew-fails");
        rig.daemon.outside.refuses.insert("renew");
        assert_eq!(rig.run(40), ["renew boost"]);
        rig.daemon.outside.refuses.clear();
        rig.step();
        assert_eq!(rig.status(Rule::Boost), Status::Unavailable("refused".to_owned()));
    }

    #[test]
    fn the_keyboard_goes_dark_when_locked_or_idle_and_comes_back_as_it_was() {
        for idle in [false, true] {
            let mut rig = Rig::new(if idle { "keys-idle" } else { "keys-locked" });
            rig.on("keyboard_idle");
            assert_eq!(rig.step(), Vec::<String>::new());
            (rig.locked, rig.idle) = (!idle, idle);
            assert_eq!(rig.step(), ["brightness 0", "light off"]);
            assert_eq!(rig.led(), "0");
            assert_eq!(rig.step(), Vec::<String>::new());
            (rig.locked, rig.idle) = (false, false);
            assert_eq!(rig.step(), ["brightness 2", "light breathing"]);
            assert_eq!(rig.daemon.outside.sent.last(), Some(&saved_light()));
        }
    }

    #[test]
    fn a_light_that_was_never_chosen_is_not_switched_off() {
        let mut rig = Rig::new("keys-unsaved");
        std::fs::remove_file(rig.root.join("keyboard-light.toml")).unwrap();
        rig.on("keyboard_idle");
        rig.locked = true;
        assert_eq!(rig.step(), ["brightness 0"]);
        // And with no backlight either there is nothing to switch.
        std::fs::remove_dir_all(rig.sys("class/leds")).unwrap();
        rig.locked = false;
        rig.step();
        assert_eq!(
            rig.status(Rule::KeyboardIdle),
            Status::Unavailable("This keyboard’s light can’t be switched off here".to_owned())
        );
    }

    #[test]
    fn a_backlight_turned_on_by_hand_is_left_and_the_rgb_light_put_back() {
        let mut rig = Rig::new("keys-hand");
        rig.on("keyboard_idle");
        rig.locked = true;
        rig.step();
        put(&rig.sys("class/leds").join(LED).join("brightness"), "1");
        assert_eq!(rig.step(), ["light breathing"]);
        rig.locked = false;
        assert_eq!(rig.step(), Vec::<String>::new());
        assert_eq!(rig.led(), "1");
    }

    #[test]
    fn background_work_is_slowed_under_pressure_and_given_what_it_had_back() {
        let mut rig = Rig::new("slices");
        // One has a ceiling of its own, below what it uses now; the other uses too little for one.
        let slices = &mut rig.daemon.outside.slices;
        slices.insert("background.slice".to_owned(), Slice { weight: 50, memory_high: 1 << 29, memory_current: 1 << 30 });
        slices.get_mut("kitchen.slice").unwrap().memory_current = (1 << 30) - 1;
        rig.on("background");
        rig.pressure(30);
        assert_eq!(
            rig.run(20),
            [
                format!("slice background.slice 20 {}", 1u64 << 29),
                "slice kitchen.slice 20 -".to_owned(),
            ]
        );
        rig.pressure(0);
        assert_eq!(
            rig.run(130),
            [
                format!("slice background.slice 50 {}", 1u64 << 29),
                format!("slice kitchen.slice {} -", u64::MAX),
            ]
        );
    }

    #[test]
    fn a_unit_that_is_not_running_is_left_out() {
        let mut rig = Rig::new("one-slice");
        rig.daemon.outside.slices.remove("kitchen.slice");
        rig.on("background");
        rig.pressure(30);
        assert_eq!(rig.run(20), [format!("slice background.slice 20 {}", 1u64 << 30)]);
    }

    /// Everything at once: locked, hot and short of memory.
    fn busy(name: &str) -> Rig {
        let mut rig = Rig::new(name);
        rig.on("boost cooler keyboard_idle background");
        rig.temperature(92);
        rig.pressure(30);
        rig.locked = true;
        rig.run(35);
        rig
    }

    fn assert_as_it_was(rig: &Rig) {
        assert_eq!(rig.led(), "2");
        assert_eq!(rig.daemon.outside.sent.last(), Some(&saved_light()));
        for slice in rig.daemon.outside.slices.values() {
            assert_eq!((slice.weight, slice.memory_high), (u64::MAX, u64::MAX));
        }
    }

    #[test]
    fn before_sleep_and_on_the_way_out_everything_is_put_back() {
        let mut rig = busy("release");
        block_on(rig.daemon.release());
        assert_as_it_was(&rig);
        assert!(rig.daemon.outside.holds.is_empty());
        assert_eq!(read(&rig.sys(COOLER_BOOST)), "off");
        assert_eq!(read(&rig.sys(POWER_LIMITS[1])), WATTS_120);
        // Asleep and awake again, it starts afresh.
        rig.said();
        assert!(rig.step().contains(&"brightness 0".to_owned()));
        assert!(state_file(&rig.root.join("run")).exists());
        block_on(rig.daemon.stop());
        assert_as_it_was(&rig);
        assert!(!state_file(&rig.root.join("run")).exists());
    }

    #[test]
    fn a_new_daemon_puts_back_what_one_that_died_left() {
        let mut rig = busy("recover");
        assert_eq!(rig.led(), "0");
        // The daemon dies: the helper's holds are the helper's to end, the rest is written down.
        let fake = std::mem::replace(&mut rig.daemon.outside, Rig::fake(&rig.root));
        rig.daemon = Daemon::new(fake, Rig::files(&rig.root));
        rig.said();
        block_on(rig.daemon.recover());
        assert_as_it_was(&rig);
        // Once is enough.
        rig.said();
        block_on(rig.daemon.recover());
        assert_eq!(rig.said(), Vec::<String>::new());
    }

    #[test]
    fn the_memory_ceiling_is_given_back_after_three_minutes_though_pressure_stays() {
        let mut rig = Rig::new("ceiling");
        rig.on("background");
        rig.pressure(30);
        let full = 1u64 << 30;
        assert_eq!(
            rig.run(20),
            [format!("slice background.slice 20 {full}"), format!("slice kitchen.slice 20 {full}")]
        );
        assert_eq!(rig.run(170), Vec::<String>::new());
        rig.daemon.outside.refuses.insert("slice kitchen");
        let high = u64::MAX;
        let lifted = [format!("slice background.slice 20 {high}"), format!("slice kitchen.slice 20 {high}")];
        assert_eq!(rig.run(10), [lifted[0].clone(), lifted[1].clone(), lifted[1].clone()]);
        rig.daemon.outside.refuses.clear();
        assert_eq!(rig.step(), [lifted[1].clone()]);
        // The smaller share of the processor stays.
        assert_eq!(rig.run(60), Vec::<String>::new());
        assert!(rig.daemon.outside.slices.values().all(|slice| (slice.weight, slice.memory_high) == (20, high)));
        rig.pressure(0);
        assert_eq!(
            rig.run(130),
            [format!("slice background.slice {} -", u64::MAX), format!("slice kitchen.slice {} -", u64::MAX)]
        );
    }

    #[test]
    fn a_keyboard_that_could_not_be_put_back_is_tried_again_at_each_step() {
        let mut rig = Rig::new("keys-again");
        rig.on("keyboard_idle");
        rig.locked = true;
        rig.step();
        rig.locked = false;
        rig.daemon.outside.refuses.extend(["brightness", "light"]);
        assert_eq!(rig.step(), ["brightness 2", "light breathing"]);
        assert_eq!(rig.step(), ["brightness 2", "light breathing"]);
        assert!(rig.daemon.undo_file().exists());
        rig.daemon.outside.refuses.clear();
        assert_eq!(rig.step(), ["brightness 2", "light breathing"]);
        assert_eq!(rig.led(), "2");
        assert!(!rig.daemon.undo_file().exists());
        assert_eq!(rig.step(), Vec::<String>::new());
    }

    #[test]
    fn a_level_chosen_after_a_put_back_failed_is_left() {
        let mut rig = Rig::new("keys-chosen");
        rig.on("keyboard_idle");
        rig.locked = true;
        rig.step();
        rig.locked = false;
        rig.daemon.outside.refuses.insert("brightness");
        rig.step();
        put(&rig.sys("class/leds").join(LED).join("brightness"), "3");
        rig.daemon.outside.refuses.clear();
        assert_eq!(rig.step(), Vec::<String>::new());
        assert_eq!(rig.led(), "3");
    }

    #[test]
    fn the_rgb_light_is_tried_again_after_the_backlight_was_turned_on_by_hand() {
        let mut rig = Rig::new("keys-hand-again");
        rig.on("keyboard_idle");
        rig.locked = true;
        rig.step();
        put(&rig.sys("class/leds").join(LED).join("brightness"), "1");
        rig.daemon.outside.refuses.insert("light");
        assert_eq!(rig.step(), ["light breathing"]);
        rig.daemon.outside.refuses.clear();
        assert_eq!(rig.step(), ["light breathing"]);
        assert_eq!(rig.step(), Vec::<String>::new());
    }

    #[test]
    fn a_slice_that_could_not_be_given_back_is_tried_again() {
        let mut rig = Rig::new("slice-again");
        rig.on("background");
        rig.pressure(30);
        rig.run(20);
        rig.daemon.outside.refuses.insert("slice kitchen");
        rig.on("");
        assert_eq!(rig.step().len(), 2);
        assert_eq!(rig.step().len(), 1);
        rig.daemon.outside.refuses.clear();
        assert_eq!(rig.step(), [format!("slice kitchen.slice {0} {0}", u64::MAX)]);
        assert_eq!(rig.step(), Vec::<String>::new());
    }

    #[test]
    fn a_slice_slowed_again_before_it_was_given_back_keeps_what_it_had_first() {
        let mut rig = Rig::new("slice-twice");
        rig.on("background");
        rig.pressure(30);
        rig.run(20);
        rig.daemon.outside.refuses.insert("slice");
        rig.on("");
        rig.step();
        rig.daemon.outside.refuses.clear();
        // Pressed again before the next step could give them back: what they read now is this daemon's own doing.
        block_on(async {
            rig.daemon.slowed = Some(rig.start);
            rig.daemon.slow(rig.start).await;
            rig.daemon.slowed = None;
            rig.daemon.unslow().await;
        });
        for slice in rig.daemon.outside.slices.values() {
            assert_eq!((slice.weight, slice.memory_high), (u64::MAX, u64::MAX));
        }
    }

    #[test]
    fn sleeping_tries_again_what_could_not_be_put_back() {
        let mut rig = Rig::new("sleep-again");
        rig.on("keyboard_idle");
        rig.locked = true;
        rig.step();
        rig.locked = false;
        rig.daemon.outside.refuses.insert("brightness");
        rig.step();
        rig.daemon.outside.refuses.clear();
        block_on(rig.daemon.release());
        assert_eq!(rig.led(), "2");
    }

    #[test]
    fn what_could_not_be_put_back_at_the_end_is_finished_by_the_next_start() {
        let mut rig = busy("stop-fails");
        rig.daemon.outside.refuses.extend(["brightness", "light", "slice"]);
        block_on(rig.daemon.stop());
        assert_eq!(rig.led(), "0");
        assert!(rig.daemon.undo_file().exists());
        rig.daemon.outside.refuses.clear();
        rig.daemon.outside.sent.clear();
        let fake = std::mem::replace(&mut rig.daemon.outside, Rig::fake(&rig.root));
        rig.daemon = Daemon::new(fake, Rig::files(&rig.root));
        block_on(rig.daemon.recover());
        assert_as_it_was(&rig);
        assert!(!rig.daemon.undo_file().exists());
    }

    #[test]
    fn a_forget_that_failed_is_made_again_until_it_works() {
        let mut rig = Rig::boosting("forget-again");
        rig.daemon.outside.refuses.insert("forget");
        put(&rig.sys(COOLER_BOOST), "off");
        assert_eq!(rig.step(), ["forget boost"]);
        assert_eq!(rig.step(), ["forget boost"]);
        rig.daemon.outside.refuses.clear();
        assert_eq!(rig.step(), ["forget boost"]);
        assert_eq!(rig.step(), Vec::<String>::new());
        assert!(rig.daemon.outside.holds.is_empty());
    }

    #[test]
    fn a_setting_back_at_what_was_held_is_released_instead() {
        let mut rig = Rig::boosting("forget-back");
        rig.daemon.outside.refuses.insert("forget");
        put(&rig.sys(COOLER_BOOST), "off");
        rig.step();
        put(&rig.sys(COOLER_BOOST), "on");
        assert_eq!(rig.step(), ["release boost"]);
        assert_eq!(read(&rig.sys(COOLER_BOOST)), "off");
        assert_eq!(rig.step(), Vec::<String>::new());
    }

    #[test]
    fn holding_a_setting_again_ends_the_wait_to_forget_it() {
        let mut rig = Rig::boosting("forget-held");
        rig.daemon.outside.refuses.insert("forget");
        put(&rig.sys(COOLER_BOOST), "off");
        rig.step();
        rig.on("");
        let now = rig.start + Duration::from_secs(rig.seconds);
        block_on(rig.daemon.hold(now, Rule::Boost, COOLER_BOOST, "on".to_owned()));
        rig.said();
        assert_eq!(rig.step(), Vec::<String>::new());
    }

    #[test]
    fn a_sleep_counts_for_30_seconds_without_a_word_of_waking() {
        let now = Instant::now();
        assert!(!still_asleep(None, now));
        assert!(still_asleep(Some(now), now + Duration::from_secs(29)));
        assert!(!still_asleep(Some(now), now + Duration::from_secs(30)));
    }

    #[test]
    fn a_read_that_is_never_answered_is_given_up_on() {
        assert_eq!(block_on(within(Duration::from_millis(10), std::future::pending::<u8>())), None);
        assert_eq!(block_on(within(Duration::from_secs(5), std::future::ready(5))), Some(5));
    }

    #[test]
    fn the_charger_and_the_config_are_read_at_every_step() {
        let mut rig = Rig::boosting("unplug");
        put(&rig.sys("class/power_supply/ADP1/online"), "0\n");
        assert_eq!(rig.step(), ["release boost"]);
        // No charger listed at all is a machine that is always plugged in.
        std::fs::remove_dir_all(rig.sys("class/power_supply/ADP1")).unwrap();
        assert_eq!(rig.step(), ["hold boost on"]);
    }
}
