//! CPU policy: which cores background work may use, which power-profiles-daemon profile to ask for, and
//! which app's scope gets the focus boost. All of it is decided here from plain values (the CPU topology, the
//! power source, instants), so none of it needs systemd, a compositor or a real machine; `main` applies it.

use std::collections::BTreeSet;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::config::{EfficientCores, Power, Profile};

/// A set of CPU numbers, as the kernel writes them (`0-5,8,10-11`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CpuSet(BTreeSet<u32>);

impl CpuSet {
    /// Reads a kernel CPU list. Empty text is the empty set; anything malformed is `None`.
    pub fn parse(text: &str) -> Option<Self> {
        let mut cpus = BTreeSet::new();
        for part in text.trim().split(',').filter(|part| !part.is_empty()) {
            let (first, last): (u32, u32) = match part.split_once('-') {
                Some((first, last)) => (first.trim().parse().ok()?, last.trim().parse().ok()?),
                None => {
                    let cpu: u32 = part.trim().parse().ok()?;
                    (cpu, cpu)
                }
            };
            if first > last || last > 8191 {
                return None;
            }
            cpus.extend(first..=last);
        }
        Some(Self(cpus))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The kernel's notation again: `0-3,8`.
    pub fn list(&self) -> String {
        let mut out = Vec::new();
        let mut cpus = self.0.iter().copied().peekable();
        while let Some(first) = cpus.next() {
            let mut last = first;
            while cpus.next_if_eq(&(last + 1)).is_some() {
                last += 1;
            }
            out.push(if first == last {
                first.to_string()
            } else {
                format!("{first}-{last}")
            });
        }
        out.join(",")
    }

    /// The bit mask systemd's `AllowedCPUs` takes on D-Bus: bit `n % 8` of byte `n / 8` is CPU `n`.
    pub fn mask(&self) -> Vec<u8> {
        let Some(last) = self.0.last() else {
            return Vec::new();
        };
        let mut mask = vec![0u8; *last as usize / 8 + 1];
        for cpu in &self.0 {
            mask[*cpu as usize / 8] |= 1 << (cpu % 8);
        }
        mask
    }

    fn minus(&self, other: &CpuSet) -> CpuSet {
        CpuSet(self.0.difference(&other.0).copied().collect())
    }

    fn within(&self, other: &CpuSet) -> CpuSet {
        CpuSet(self.0.intersection(&other.0).copied().collect())
    }
}

/// What sysfs says about the CPUs, as text, so a test can say it without a machine.
#[derive(Clone, Debug, Default)]
pub struct Sysfs {
    /// `devices/system/cpu/online`.
    pub online: String,
    /// `devices/cpu_core/cpus` (Intel's performance cores), if there is such a file.
    pub core: Option<String>,
    /// `devices/cpu_atom/cpus` (Intel's efficiency cores).
    pub atom: Option<String>,
    /// `devices/cpu_lowpower/cpus` (Intel's low-power efficiency cores).
    pub lowpower: Option<String>,
    /// Each CPU's `cpu_capacity`, where the kernel gives one (Arm, and anywhere it is set).
    pub capacities: Vec<(u32, u32)>,
}

impl Sysfs {
    /// Reads them under `root`, which is `/sys`.
    pub fn read(root: &Path) -> Self {
        let text = |path: &str| std::fs::read_to_string(root.join(path)).ok();
        let cpu = root.join("devices/system/cpu");
        let mut capacities = Vec::new();
        for entry in std::fs::read_dir(&cpu).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let Some(number) = name.to_str().and_then(|name| name.strip_prefix("cpu")) else {
                continue;
            };
            let capacity = std::fs::read_to_string(entry.path().join("cpu_capacity"))
                .ok()
                .and_then(|text| text.trim().parse().ok());
            if let (Ok(number), Some(capacity)) = (number.parse(), capacity) {
                capacities.push((number, capacity));
            }
        }
        Self {
            online: text("devices/system/cpu/online").unwrap_or_default(),
            core: text("devices/cpu_core/cpus"),
            atom: text("devices/cpu_atom/cpus"),
            lowpower: text("devices/cpu_lowpower/cpus"),
            capacities,
        }
    }
}

/// The machine's CPUs, and which of them are efficiency cores. `efficient` is `None` on a machine whose cores are
/// all alike, which is most of them: nothing is pinned there.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Topology {
    pub efficient: Option<CpuSet>,
}

impl Topology {
    pub fn detect(root: &Path) -> Self {
        Self::from_sysfs(&Sysfs::read(root))
    }

    /// Intel's hybrid files first (`cpu_atom`, and `cpu_lowpower` where there is one), then `cpu_capacity`: the CPUs
    /// with the lowest capacity, if capacities differ. A set that is empty, offline or every CPU is no set.
    pub fn from_sysfs(sysfs: &Sysfs) -> Self {
        let parse = |text: &Option<String>| text.as_deref().and_then(CpuSet::parse);
        let mut efficient = CpuSet::default();
        for text in [&sysfs.atom, &sysfs.lowpower] {
            if let Some(set) = parse(text) {
                efficient.0.extend(set.0);
            }
        }
        if efficient.is_empty() && sysfs.capacities.len() > 1 {
            let lowest = sysfs.capacities.iter().map(|(_, c)| *c).min().unwrap_or(0);
            let highest = sysfs.capacities.iter().map(|(_, c)| *c).max().unwrap_or(0);
            if lowest < highest {
                efficient.0.extend(
                    sysfs
                        .capacities
                        .iter()
                        .filter(|(_, capacity)| *capacity == lowest)
                        .map(|(cpu, _)| *cpu),
                );
            }
        }
        let online = CpuSet::parse(&sysfs.online).filter(|online| !online.is_empty());
        let efficient = match online {
            Some(online) => efficient.within(&online),
            None => efficient,
        };
        // A machine with nothing but efficiency cores has no other cores to keep work away from.
        let others = match CpuSet::parse(&sysfs.online) {
            Some(online) if !online.is_empty() => online.minus(&efficient),
            _ => parse(&sysfs.core).unwrap_or_default().minus(&efficient),
        };
        Self {
            efficient: (!efficient.is_empty() && !others.is_empty()).then_some(efficient),
        }
    }
}

/// What to apply for the power source now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    /// The cores `background.slice` may use; `None` lets it use all of them.
    pub background_cpus: Option<CpuSet>,
    /// The power-profiles-daemon profile to ask for, if it is ours to set.
    pub profile: Option<Profile>,
}

pub fn plan(config: &Power, topology: &Topology, on_battery: bool) -> Plan {
    let pinned = match config.efficient_cores {
        EfficientCores::Always => true,
        EfficientCores::Battery => on_battery,
        EfficientCores::Never => false,
    };
    Plan {
        background_cpus: topology.efficient.clone().filter(|_| pinned),
        profile: config.power_profiles.then_some(if on_battery {
            config.battery_profile
        } else {
            config.plugged_in_profile
        }),
    }
}

/// How long an app has to keep the focus before it is boosted.
pub const BOOST_AFTER: Duration = Duration::from_secs(2);
/// The weight a boosted scope gets; the default is 100.
pub const BOOST_WEIGHT: u64 = 150;

/// A change of `CPUWeight` to make.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Weight {
    /// Raise this scope to [`BOOST_WEIGHT`].
    Boost(String),
    /// Put this scope back to the default.
    Restore(String),
}

/// The focus boost: the focused app's scopes are raised once it has kept the focus for [`BOOST_AFTER`], and the app
/// before it goes back at the same moment. Switching between windows quickly changes nothing.
#[derive(Debug, Default)]
pub struct Boost {
    /// The app boosted now, and the scopes that got the boost.
    boosted: Option<(String, Vec<String>)>,
    /// The app that has the focus but is not boosted yet, and since when.
    waiting: Option<(Option<String>, Instant)>,
}

impl Boost {
    /// The focus moved to `app` (the window's app ID; `None` for no window) at `now`. Returns when to call [`tick`]
    /// next, if anything is due.
    ///
    /// [`tick`]: Boost::tick
    pub fn focus(&mut self, now: Instant, app: Option<String>) -> Option<Instant> {
        if self.boosted.as_ref().map(|(boosted, _)| boosted) == app.as_ref() {
            self.waiting = None;
            return None;
        }
        match &self.waiting {
            Some((waiting, _)) if *waiting == app => {}
            _ => self.waiting = Some((app, now)),
        }
        self.waiting.as_ref().map(|(_, since)| *since + BOOST_AFTER)
    }

    /// Makes the change that is due at `now`, if the hysteresis has run out. `scopes` says which scopes an app has now.
    pub fn tick(&mut self, now: Instant, scopes: impl Fn(&str) -> Vec<String>) -> Vec<Weight> {
        let Some((_, since)) = &self.waiting else {
            return Vec::new();
        };
        if now.saturating_duration_since(*since) < BOOST_AFTER {
            return Vec::new();
        }
        let app = self.waiting.take().and_then(|(app, _)| app);
        let mut changes = self.restore();
        if let Some(app) = app {
            let units = scopes(&app);
            changes.extend(units.iter().cloned().map(Weight::Boost));
            self.boosted = Some((app, units));
        }
        changes
    }

    /// Puts back whatever is boosted, for when the boost is switched off or the daemon stops.
    pub fn restore(&mut self) -> Vec<Weight> {
        self.waiting = None;
        self.boosted
            .take()
            .map(|(_, units)| units)
            .unwrap_or_default()
            .into_iter()
            .map(Weight::Restore)
            .collect()
    }
}

/// The scopes under `app.slice` that belong to a window's app ID: ones launched for the desktop file it is named
/// after (`firefox` for `firefox.desktop`; `Firefox` and `org.mozilla.firefox` too). The compositor gives no process
/// to look up, so this is a match by name. `units` are unit names; ones that are not Autark's scopes are skipped.
pub fn scopes_for(app_id: &str, units: &[String]) -> Vec<String> {
    let last = |name: &str| name.rsplit('.').next().unwrap_or(name).to_lowercase();
    units
        .iter()
        .filter(|unit| {
            autark_common::launch::parse_scope_name(unit).is_some_and(|scope| {
                scope.app.eq_ignore_ascii_case(app_id) || last(&scope.app) == last(app_id)
            })
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(text: &str) -> CpuSet {
        CpuSet::parse(text).unwrap()
    }

    #[test]
    fn cpu_lists_read_and_write_back() {
        assert_eq!(set("0-3,8,10-11\n").list(), "0-3,8,10-11");
        assert_eq!(set("").list(), "");
        assert_eq!(set("5").list(), "5");
        assert_eq!(set("2,0,1").list(), "0-2");
        assert_eq!(CpuSet::parse("3-1"), None);
        assert_eq!(CpuSet::parse("a"), None);
    }

    #[test]
    fn the_mask_has_a_bit_per_cpu() {
        assert_eq!(set("12-15").mask(), [0x00, 0xf0]);
        assert_eq!(set("0,9").mask(), [0x01, 0x02]);
        assert!(set("").mask().is_empty());
    }

    /// The i7-13620H: 6 P-cores with hyperthreads (0-11) and 4 E-cores (12-15).
    fn laptop() -> Sysfs {
        Sysfs {
            online: "0-15\n".into(),
            core: Some("0-11\n".into()),
            atom: Some("12-15\n".into()),
            ..Sysfs::default()
        }
    }

    #[test]
    fn the_e_cores_of_a_hybrid_intel_cpu_are_cpu_atom() {
        let topology = Topology::from_sysfs(&laptop());
        assert_eq!(topology.efficient.unwrap().list(), "12-15");
    }

    #[test]
    fn low_power_cores_count_as_efficient_too() {
        let mut sysfs = laptop();
        sysfs.lowpower = Some("16-17\n".into());
        sysfs.online = "0-17".into();
        assert_eq!(
            Topology::from_sysfs(&sysfs).efficient.unwrap().list(),
            "12-17"
        );
    }

    #[test]
    fn offline_e_cores_are_left_out() {
        let mut sysfs = laptop();
        sysfs.online = "0-13".into();
        assert_eq!(
            Topology::from_sysfs(&sysfs).efficient.unwrap().list(),
            "12-13"
        );
    }

    #[test]
    fn an_ordinary_cpu_has_no_efficient_cores() {
        let sysfs = Sysfs {
            online: "0-7".into(),
            ..Sysfs::default()
        };
        assert_eq!(Topology::from_sysfs(&sysfs).efficient, None);
        // Same capacity everywhere is not hybrid either.
        let sysfs = Sysfs {
            online: "0-3".into(),
            capacities: (0..4).map(|cpu| (cpu, 1024)).collect(),
            ..Sysfs::default()
        };
        assert_eq!(Topology::from_sysfs(&sysfs).efficient, None);
    }

    #[test]
    fn capacity_finds_the_little_cores_where_there_is_no_core_type() {
        let sysfs = Sysfs {
            online: "0-7".into(),
            capacities: vec![
                (0, 430),
                (1, 430),
                (2, 430),
                (3, 430),
                (4, 1024),
                (5, 1024),
                (6, 1024),
                (7, 1024),
            ],
            ..Sysfs::default()
        };
        assert_eq!(
            Topology::from_sysfs(&sysfs).efficient.unwrap().list(),
            "0-3"
        );
    }

    #[test]
    fn missing_or_odd_files_mean_no_hybrid() {
        assert_eq!(Topology::from_sysfs(&Sysfs::default()).efficient, None);
        let sysfs = Sysfs {
            atom: Some("junk".into()),
            online: "0-3".into(),
            ..Sysfs::default()
        };
        assert_eq!(Topology::from_sysfs(&sysfs).efficient, None);
        // Only efficiency cores: nowhere else to keep work off them.
        let sysfs = Sysfs {
            online: "0-3".into(),
            atom: Some("0-3".into()),
            ..Sysfs::default()
        };
        assert_eq!(Topology::from_sysfs(&sysfs).efficient, None);
    }

    #[test]
    fn detects_from_a_sys_folder() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("power-sys-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (file, text) in [
            ("devices/system/cpu/online", "0-3\n"),
            ("devices/cpu_core/cpus", "0-1\n"),
            ("devices/cpu_atom/cpus", "2-3\n"),
        ] {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let topology = Topology::detect(&root);
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(topology.efficient.unwrap().list(), "2-3");
    }

    fn hybrid() -> Topology {
        Topology::from_sysfs(&laptop())
    }

    #[test]
    fn background_work_moves_to_the_e_cores_on_battery_only_by_default() {
        let config = Power::default();
        assert_eq!(
            plan(&config, &hybrid(), true)
                .background_cpus
                .unwrap()
                .list(),
            "12-15"
        );
        assert_eq!(plan(&config, &hybrid(), false).background_cpus, None);
    }

    #[test]
    fn the_setting_changes_when_the_e_cores_are_used() {
        let always = Power {
            efficient_cores: EfficientCores::Always,
            ..Power::default()
        };
        assert!(plan(&always, &hybrid(), false).background_cpus.is_some());
        let never = Power {
            efficient_cores: EfficientCores::Never,
            ..Power::default()
        };
        assert_eq!(plan(&never, &hybrid(), true).background_cpus, None);
    }

    #[test]
    fn a_machine_without_e_cores_pins_nothing() {
        let flat = Topology::default();
        let always = Power {
            efficient_cores: EfficientCores::Always,
            ..Power::default()
        };
        assert_eq!(plan(&always, &flat, true).background_cpus, None);
    }

    #[test]
    fn the_profile_follows_the_power_source() {
        let config = Power::default();
        assert_eq!(
            plan(&config, &hybrid(), true).profile,
            Some(Profile::PowerSaver)
        );
        assert_eq!(
            plan(&config, &hybrid(), false).profile,
            Some(Profile::Balanced)
        );
        let config = Power {
            plugged_in_profile: Profile::Performance,
            ..config
        };
        assert_eq!(
            plan(&config, &hybrid(), false).profile,
            Some(Profile::Performance)
        );
        let off = Power {
            power_profiles: false,
            ..config
        };
        assert_eq!(plan(&off, &hybrid(), true).profile, None);
    }

    fn app(name: &str) -> Option<String> {
        Some(name.to_owned())
    }

    fn scopes(app: &str) -> Vec<String> {
        vec![format!("app-autark-{app}-0123abcd.scope")]
    }

    #[test]
    fn an_app_is_boosted_after_two_seconds_of_focus() {
        let (mut boost, start) = (Boost::default(), Instant::now());
        assert_eq!(
            boost.focus(start, app("firefox")),
            Some(start + BOOST_AFTER)
        );
        assert!(
            boost
                .tick(start + Duration::from_millis(1999), scopes)
                .is_empty()
        );
        assert_eq!(
            boost.tick(start + BOOST_AFTER, scopes),
            [Weight::Boost("app-autark-firefox-0123abcd.scope".into())]
        );
        // Nothing more is due.
        assert!(boost.tick(start + BOOST_AFTER * 2, scopes).is_empty());
    }

    #[test]
    fn switching_quickly_changes_nothing_and_the_timer_restarts() {
        let (mut boost, start) = (Boost::default(), Instant::now());
        boost.focus(start, app("firefox"));
        let later = start + Duration::from_millis(1500);
        assert_eq!(boost.focus(later, app("gimp")), Some(later + BOOST_AFTER));
        assert!(boost.tick(start + BOOST_AFTER, scopes).is_empty());
        let changes = boost.tick(later + BOOST_AFTER, scopes);
        assert_eq!(
            changes,
            [Weight::Boost("app-autark-gimp-0123abcd.scope".into())]
        );
    }

    #[test]
    fn the_previous_app_goes_back_when_the_next_is_boosted() {
        let (mut boost, start) = (Boost::default(), Instant::now());
        boost.focus(start, app("firefox"));
        boost.tick(start + BOOST_AFTER, scopes);
        let switch = start + Duration::from_secs(10);
        boost.focus(switch, app("gimp"));
        // Until the hysteresis ends, Firefox keeps its boost.
        assert!(
            boost
                .tick(switch + Duration::from_secs(1), scopes)
                .is_empty()
        );
        assert_eq!(
            boost.tick(switch + BOOST_AFTER, scopes),
            [
                Weight::Restore("app-autark-firefox-0123abcd.scope".into()),
                Weight::Boost("app-autark-gimp-0123abcd.scope".into()),
            ]
        );
    }

    #[test]
    fn coming_back_to_the_boosted_app_inside_the_delay_changes_nothing() {
        let (mut boost, start) = (Boost::default(), Instant::now());
        boost.focus(start, app("firefox"));
        boost.tick(start + BOOST_AFTER, scopes);
        let away = start + Duration::from_secs(10);
        boost.focus(away, app("gimp"));
        assert_eq!(
            boost.focus(away + Duration::from_secs(1), app("firefox")),
            None
        );
        assert!(boost.tick(away + Duration::from_secs(5), scopes).is_empty());
    }

    #[test]
    fn no_focused_window_ends_the_boost_after_the_delay() {
        let (mut boost, start) = (Boost::default(), Instant::now());
        boost.focus(start, app("firefox"));
        boost.tick(start + BOOST_AFTER, scopes);
        let gone = start + Duration::from_secs(10);
        boost.focus(gone, None);
        assert_eq!(
            boost.tick(gone + BOOST_AFTER, scopes),
            [Weight::Restore("app-autark-firefox-0123abcd.scope".into())]
        );
    }

    #[test]
    fn an_app_with_no_scope_of_ours_boosts_nothing_and_restore_puts_back() {
        let (mut boost, start) = (Boost::default(), Instant::now());
        boost.focus(start, app("foot"));
        assert!(boost.tick(start + BOOST_AFTER, |_| Vec::new()).is_empty());
        boost.focus(start + BOOST_AFTER, app("firefox"));
        boost.tick(start + BOOST_AFTER * 2, scopes);
        assert_eq!(
            boost.restore(),
            [Weight::Restore("app-autark-firefox-0123abcd.scope".into())]
        );
        assert!(boost.restore().is_empty());
    }

    #[test]
    fn a_window_finds_the_scopes_of_its_desktop_file() {
        let units: Vec<String> = [
            "app-autark-firefox-0123abcd.scope",
            "app-autark-firefox-89abcdef.scope",
            "app-autark-org.gnome.Nautilus-0123abcd.scope",
            "app-autark-gimp-0123abcd.scope",
            "app-flatpak-firefox-1234.scope",
            "session-1.scope",
        ]
        .map(String::from)
        .into();
        assert_eq!(scopes_for("firefox", &units), units[..2]);
        assert_eq!(scopes_for("Firefox", &units), units[..2]);
        assert_eq!(scopes_for("org.gnome.Nautilus", &units), [units[2].clone()]);
        assert_eq!(scopes_for("nautilus", &units), [units[2].clone()]);
        assert!(scopes_for("foot", &units).is_empty());
    }
}
