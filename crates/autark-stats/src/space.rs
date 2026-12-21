//! Free space on the filesystems that matter, noticed with no window open: a slow timer reads `statvfs`, and a
//! filesystem that falls to 10 % free (then 5 %) is reported once per crossing, so a notice can ask the user to free up
//! space. Free means what an ordinary user can still write (`f_bavail`), not what root could.
//!
//! [`check`] takes the reading as an argument, so its decisions are tested without a disk.

use std::collections::HashMap;
use std::io;
use std::time::Duration;

/// Where to look. A mount that shares its filesystem with an earlier one (`/var` on `/`) is reported once, under the
/// earlier name.
pub const MOUNTS: [&str; 3] = ["/", "/home", "/var"];

/// Falls to this share free (percent) or below: a low tier, and a notice. Climbing out needs [`LOW_OFF`].
pub const LOW_AT: f64 = 10.0;
pub const LOW_OFF: f64 = 12.0;
/// Likewise for the critical tier, and an urgent notice.
pub const CRITICAL_AT: f64 = 5.0;
pub const CRITICAL_OFF: f64 = 7.0;

/// How often to look, and how often while some filesystem is short, to see it recover.
pub const EVERY: Duration = Duration::from_secs(5 * 60);
pub const EVERY_WHEN_SHORT: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    #[default]
    Ok,
    /// 10 % free or less.
    Low,
    /// 5 % free or less.
    Critical,
}

impl Tier {
    pub fn name(self) -> &'static str {
        match self {
            Tier::Ok => "ok",
            Tier::Low => "low",
            Tier::Critical => "critical",
        }
    }
}

/// What `statvfs` says about one filesystem.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Usage {
    /// Tells filesystems apart: two mounts with the same id are one filesystem.
    pub id: u64,
    /// Bytes in use.
    pub used: u64,
    /// Bytes an ordinary user can still write.
    pub avail: u64,
}

impl Usage {
    /// The share still free, in percent, as `df` would count it: of what a user can ever use, so space kept back for root
    /// does not make a full disk look half empty.
    pub fn free_percent(&self) -> f64 {
        let total = self.used.saturating_add(self.avail);
        if total == 0 {
            return 100.0;
        }
        self.avail as f64 * 100.0 / total as f64
    }
}

/// Reads one mount for real.
pub fn statvfs(mount: &str) -> io::Result<Usage> {
    let stat = rustix::fs::statvfs(mount)?;
    let unit = stat.f_frsize.max(1);
    // Some filesystems have no id of their own; the device number then tells them apart.
    let id = if stat.f_fsid != 0 {
        stat.f_fsid
    } else {
        std::os::unix::fs::MetadataExt::dev(&std::fs::metadata(mount)?)
    };
    Ok(Usage {
        id,
        used: stat
            .f_blocks
            .saturating_sub(stat.f_bfree)
            .saturating_mul(unit),
        avail: stat.f_bavail.saturating_mul(unit),
    })
}

/// A filesystem that changed tier.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub mount: String,
    pub tier: Tier,
    pub free_percent: f64,
    /// It got worse: say so, urgently if the tier is critical. Climbing back, or staying put, never does.
    pub notice: bool,
    /// It is back to ok: the notice about it, if still up, can go.
    pub recovered: bool,
}

/// The tier of each filesystem as last seen.
#[derive(Debug, Default)]
pub struct Machine {
    seen: HashMap<u64, Tier>,
}

impl Machine {
    /// The tier a reading calls for, leaving the current one only past the higher threshold.
    fn classify(&self, id: u64, free_percent: f64) -> Tier {
        let was = self.seen.get(&id).copied().unwrap_or_default();
        let critical = if was == Tier::Critical {
            CRITICAL_OFF
        } else {
            CRITICAL_AT
        };
        let low = if was >= Tier::Low { LOW_OFF } else { LOW_AT };
        if free_percent <= critical {
            Tier::Critical
        } else if free_percent <= low {
            Tier::Low
        } else {
            Tier::Ok
        }
    }

    /// Whether any filesystem is short now, so the next look comes sooner.
    pub fn short(&self) -> bool {
        self.seen.values().any(|tier| *tier != Tier::Ok)
    }

    pub fn next_check(&self) -> Duration {
        if self.short() {
            EVERY_WHEN_SHORT
        } else {
            EVERY
        }
    }
}

/// One look at `mounts`: reads each through `read`, skips a mount that shares a filesystem with an earlier one, and
/// returns the filesystems whose tier changed. A mount that cannot be read is passed to `failed` and left as it was.
pub fn check(
    machine: &mut Machine,
    mounts: &[&str],
    mut read: impl FnMut(&str) -> io::Result<Usage>,
    mut failed: impl FnMut(&str, &io::Error),
) -> Vec<Change> {
    let mut looked: Vec<u64> = Vec::new();
    let mut changes = Vec::new();
    for mount in mounts {
        let usage = match read(mount) {
            Ok(usage) => usage,
            Err(err) => {
                failed(mount, &err);
                continue;
            }
        };
        // Nothing to run out of on a filesystem with no blocks.
        if looked.contains(&usage.id) || usage.used.saturating_add(usage.avail) == 0 {
            continue;
        }
        looked.push(usage.id);
        let free_percent = usage.free_percent();
        let tier = machine.classify(usage.id, free_percent);
        let was = machine.seen.insert(usage.id, tier).unwrap_or_default();
        if tier != was {
            changes.push(Change {
                mount: (*mount).to_owned(),
                tier,
                free_percent,
                notice: tier > was,
                recovered: tier == Tier::Ok,
            });
        }
    }
    changes
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A filesystem of 1000 bytes with `free` percent writable.
    fn usage(id: u64, free: u64) -> Usage {
        Usage {
            id,
            used: 1000 - free * 10,
            avail: free * 10,
        }
    }

    /// Looks at `/` once, as a filesystem with this much free.
    fn look(machine: &mut Machine, free: u64) -> Vec<Change> {
        check(machine, &["/"], |_| Ok(usage(1, free)), |_, _| {})
    }

    fn only(mut changes: Vec<Change>) -> Change {
        assert_eq!(changes.len(), 1, "{changes:?}");
        changes.remove(0)
    }

    #[test]
    fn eleven_percent_says_nothing_nine_asks_and_four_is_urgent() {
        let mut machine = Machine::default();
        assert!(look(&mut machine, 11).is_empty());
        let change = only(look(&mut machine, 9));
        assert_eq!((change.tier, change.notice), (Tier::Low, true));
        assert_eq!(change.mount, "/");
        let change = only(look(&mut machine, 4));
        assert_eq!((change.tier, change.notice), (Tier::Critical, true));
    }

    #[test]
    fn it_speaks_once_per_crossing() {
        let mut machine = Machine::default();
        assert_eq!(only(look(&mut machine, 9)).tier, Tier::Low);
        assert!(look(&mut machine, 9).is_empty());
        assert!(look(&mut machine, 8).is_empty());
        assert_eq!(only(look(&mut machine, 4)).tier, Tier::Critical);
        assert!(look(&mut machine, 3).is_empty());
    }

    #[test]
    fn exactly_ten_percent_is_low() {
        let mut machine = Machine::default();
        assert_eq!(only(look(&mut machine, 10)).tier, Tier::Low);
    }

    #[test]
    fn a_disk_at_the_edge_does_not_flap() {
        let mut machine = Machine::default();
        assert_eq!(only(look(&mut machine, 9)).tier, Tier::Low);
        // Over the line but not past the way out: still low, silent.
        assert!(look(&mut machine, 11).is_empty());
        assert!(look(&mut machine, 9).is_empty());
        let change = only(look(&mut machine, 13));
        assert_eq!(
            (change.tier, change.recovered, change.notice),
            (Tier::Ok, true, false)
        );
        // A new crossing speaks again.
        assert!(only(look(&mut machine, 9)).notice);
    }

    #[test]
    fn climbing_out_of_critical_is_quiet_and_going_back_in_speaks() {
        let mut machine = Machine::default();
        look(&mut machine, 4);
        assert!(look(&mut machine, 6).is_empty());
        let change = only(look(&mut machine, 8));
        assert_eq!(
            (change.tier, change.notice, change.recovered),
            (Tier::Low, false, false)
        );
        let change = only(look(&mut machine, 4));
        assert_eq!((change.tier, change.notice), (Tier::Critical, true));
    }

    #[test]
    fn a_disk_that_starts_full_is_urgent_at_once() {
        let mut machine = Machine::default();
        let change = only(look(&mut machine, 2));
        assert_eq!((change.tier, change.notice), (Tier::Critical, true));
    }

    #[test]
    fn mounts_on_one_filesystem_are_reported_once() {
        let mut machine = Machine::default();
        let changes = check(
            &mut machine,
            &["/", "/home", "/var"],
            |mount| Ok(usage(if mount == "/home" { 2 } else { 1 }, 9)),
            |_, _| {},
        );
        let mounts: Vec<&str> = changes.iter().map(|change| change.mount.as_str()).collect();
        assert_eq!(mounts, ["/", "/home"]);
    }

    #[test]
    fn an_unreadable_mount_is_reported_and_left_alone() {
        let mut machine = Machine::default();
        look(&mut machine, 9);
        let mut failures = Vec::new();
        let changes = check(
            &mut machine,
            &["/", "/home"],
            |mount| {
                if mount == "/" {
                    Err(io::Error::from(io::ErrorKind::PermissionDenied))
                } else {
                    Ok(usage(2, 50))
                }
            },
            |mount, _| failures.push(mount.to_owned()),
        );
        assert!(changes.is_empty());
        assert_eq!(failures, ["/"]);
        // `/` is still low, so there is nothing new to say when it reads again.
        assert!(look(&mut machine, 9).is_empty());
    }

    #[test]
    fn space_kept_for_root_does_not_count_as_free() {
        // 1000 blocks, 950 in use, 50 free to root but only 10 to a user: a user has 10 of the 960 they can use.
        let usage = Usage {
            id: 1,
            used: 950,
            avail: 10,
        };
        assert!((usage.free_percent() - 10.0 * 100.0 / 960.0).abs() < 1e-9);
    }

    #[test]
    fn a_filesystem_with_no_blocks_is_skipped() {
        let mut machine = Machine::default();
        let none = Usage {
            id: 1,
            used: 0,
            avail: 0,
        };
        assert!(check(&mut machine, &["/proc"], |_| Ok(none), |_, _| {}).is_empty());
    }

    #[test]
    fn looks_sooner_while_something_is_short() {
        let mut machine = Machine::default();
        assert_eq!(machine.next_check(), EVERY);
        look(&mut machine, 9);
        assert_eq!(machine.next_check(), EVERY_WHEN_SHORT);
        look(&mut machine, 50);
        assert_eq!(machine.next_check(), EVERY);
    }

    #[test]
    fn the_real_statvfs_reads_the_root() {
        let usage = statvfs("/").unwrap();
        assert!(usage.used > 0);
        assert!(usage.free_percent() <= 100.0);
    }
}
