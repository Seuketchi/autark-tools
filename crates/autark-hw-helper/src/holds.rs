//! Settings held for a caller, such as the fans at full speed while the CPU is hot, and put back whatever happens to
//! that caller or to this helper. What a setting was before is on disk before the setting changes, so a crash or a
//! reboot can't lose it: `--revert` and the next start read it from there.
//!
//! A hold that its caller releases goes back to what was there before. One that ends any other way goes to what is
//! safe: Cooler Boost off and the fans on automatic, and the CPU's limits as they were.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use zbus::fdo::Error;

use crate::policy;

/// How long a hold lasts unless its caller asks for it again.
pub const LEASE: Duration = Duration::from_secs(120);

struct Hold {
    path: String,
    /// What the setting was before it was first held.
    prior: String,
    /// What it's held at, as asked for.
    value: String,
    /// What it read just after it was set, which the kernel may have rounded. `None` if it couldn't be read.
    left: Option<String>,
    /// The caller's unique bus name; `None` once the hold has ended and the setting is still to be put back.
    by: Option<String>,
    until: Instant,
}

pub struct Holds {
    sys: PathBuf,
    /// One line a hold: the path, a tab, and what the setting was before.
    file: PathBuf,
    held: Vec<Hold>,
    /// Reads a setting; a test stands in for a kernel that rounds what it's given.
    read: fn(&Path) -> Result<String, Error>,
}

/// What a setting is now.
fn read(file: &Path) -> Result<String, Error> {
    std::fs::read_to_string(file)
        .map(|text| text.trim().to_owned())
        .map_err(|error| Error::Failed(format!("{}: {error}", file.display())))
}

/// Writes a setting that's there; it never makes a file.
pub fn write(file: &Path, value: &str) -> Result<(), Error> {
    std::fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(file)
        .and_then(|mut file| file.write_all(value.as_bytes()))
        .map_err(|error| Error::Failed(format!("{}: {error}", file.display())))
}

impl Holds {
    /// The holds in `file`, all of them ended: whoever asked for them asked a helper that's gone.
    pub fn open(sys: &Path, file: &Path) -> Holds {
        let saved = std::fs::read_to_string(file).unwrap_or_else(|error| {
            if error.kind() != std::io::ErrorKind::NotFound {
                eprintln!("hardware helper: {}: {error}", file.display());
            }
            String::new()
        });
        let held = saved
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .filter(|(path, prior)| policy::holdable(sys, path).is_some() && !prior.is_empty())
            .map(|(path, prior)| Hold {
                path: path.to_owned(),
                prior: prior.to_owned(),
                value: String::new(),
                left: None,
                by: None,
                until: Instant::now(),
            })
            .collect();
        Holds {
            sys: sys.to_owned(),
            file: file.to_owned(),
            held,
            read,
        }
    }

    /// Puts what there is to put back on disk, whole or not at all, and removes the file when there's nothing.
    fn save(&self) -> std::io::Result<()> {
        if self.held.is_empty() {
            return match std::fs::remove_file(&self.file) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            };
        }
        let new = self.file.with_extension("new");
        let mut file = std::fs::File::create(&new)?;
        for hold in &self.held {
            writeln!(file, "{}\t{}", hold.path, hold.prior)?;
        }
        file.sync_all()?;
        std::fs::rename(&new, &self.file)?;
        // The new name is only safe from a power cut once the folder is on disk too.
        match self.file.parent() {
            Some(folder) => std::fs::File::open(folder)?.sync_all(),
            None => Ok(()),
        }
    }

    /// Saves after a hold has ended. If that fails the setting is put back once more by the next start, which is no
    /// reason to tell the caller its request failed.
    fn save_ended(&self) {
        if let Err(error) = self.save() {
            eprintln!("hardware helper: {}: {error}", self.file.display());
        }
    }

    /// Sets `path` to `value` for `by` until `LEASE` after `now`. The same caller may ask again: with the same value
    /// that only renews the lease and writes nothing, so a change made by hand meanwhile stays.
    pub fn hold(&mut self, by: &str, path: &str, value: &str, now: Instant) -> Result<(), Error> {
        let (file, value) = policy::hold(&self.sys, path, value).map_err(Error::InvalidArgs)?;
        let known = self.held.iter().position(|hold| hold.path == path);
        let prior = match known.map(|at| &mut self.held[at]) {
            Some(hold) if hold.by.as_deref().is_some_and(|other| other != by) => {
                return Err(Error::AccessDenied(
                    "something else is holding that setting".to_owned(),
                ));
            }
            Some(hold) if hold.by.is_some() && hold.value == value => {
                hold.until = now + LEASE;
                return Ok(());
            }
            Some(hold) => hold.prior.clone(),
            None => (self.read)(&file)?,
        };
        if prior.is_empty() {
            return Err(Error::Failed("that setting has no value now".to_owned()));
        }
        if policy::raises_power(path, &value, &prior) {
            return Err(Error::InvalidArgs(
                "a power limit can only be held at or below what it was".to_owned(),
            ));
        }
        let at = known.unwrap_or(self.held.len());
        if known.is_none() {
            self.held.push(Hold {
                path: path.to_owned(),
                prior,
                value: String::new(),
                left: None,
                by: None,
                until: now,
            });
            // Before the setting changes, so there's no moment when only this process knows what it was.
            if let Err(error) = self.save() {
                self.held.pop();
                // It may have got as far as the new file; nothing changed, so there's nothing to put back.
                self.save_ended();
                return Err(Error::Failed(format!("{}: {error}", self.file.display())));
            }
        }
        if let Err(error) = write(&file, &value) {
            if known.is_none() {
                self.held.pop();
                self.save_ended();
            }
            return Err(error);
        }
        let left = (self.read)(&file).ok();
        let hold = &mut self.held[at];
        hold.value = value;
        hold.left = left;
        hold.by = Some(by.to_owned());
        hold.until = now + LEASE;
        Ok(())
    }

    /// Where `by`'s hold on `path` is in the list, and the setting's file. `None` if nobody holds it, and an error if
    /// someone else does.
    fn own(&self, by: &str, path: &str) -> Result<Option<(usize, PathBuf)>, Error> {
        let Some(at) = self
            .held
            .iter()
            .position(|hold| hold.path == path && hold.by.is_some())
        else {
            return Ok(None);
        };
        if self.held[at].by.as_deref() != Some(by) {
            return Err(Error::AccessDenied(
                "something else is holding that setting".to_owned(),
            ));
        }
        let file = policy::holdable(&self.sys, path)
            .ok_or_else(|| Error::InvalidArgs("that setting can't be held".to_owned()))?;
        Ok(Some((at, file)))
    }

    /// Ends `by`'s hold on `path` and puts back what was there before it. Nothing held is nothing to do.
    pub fn release(&mut self, by: &str, path: &str) -> Result<(), Error> {
        let Some((at, file)) = self.own(by, path)? else {
            return Ok(());
        };
        write(&file, &self.held[at].prior)?;
        self.held.remove(at);
        self.save_ended();
        Ok(())
    }

    /// Ends `by`'s hold on `path` and leaves the setting as it is, for one that was changed by hand while it was held.
    /// Refused unless it can be seen to have changed: otherwise a program could hold the CPU at its slowest, let go, and
    /// leave it so for good.
    pub fn let_go(&mut self, by: &str, path: &str) -> Result<(), Error> {
        let Some((at, file)) = self.own(by, path)? else {
            return Ok(());
        };
        let now = (self.read)(&file)?;
        if self.held[at].left.as_ref().is_none_or(|left| *left == now) {
            return Err(Error::Failed(
                "that setting is still as the hold left it; release it instead".to_owned(),
            ));
        }
        let hold = self.held.remove(at);
        // While it's on record, the next start would put the old value back over the change.
        if let Err(error) = self.save() {
            self.held.insert(at, hold);
            // The record may be gone already, and the hold is still there.
            self.save_ended();
            return Err(Error::Failed(format!("{}: {error}", self.file.display())));
        }
        Ok(())
    }

    /// Ends a hold on `path` without putting anything back: someone has just chosen another value for it.
    pub fn drop_record(&mut self, path: &str) {
        let before = self.held.len();
        self.held.retain(|hold| hold.path != path);
        if self.held.len() != before {
            self.save_ended();
        }
    }

    /// The bus names that hold something.
    pub fn holders(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .held
            .iter()
            .filter_map(|hold| hold.by.clone())
            .collect();
        names.sort();
        names.dedup();
        names
    }

    /// Ends the holds whose lease is over at `now` and those of the callers in `gone`, and puts their settings back.
    pub fn end(&mut self, now: Instant, gone: &[String]) {
        for hold in &mut self.held {
            if hold.until <= now || hold.by.as_ref().is_some_and(|by| gone.contains(by)) {
                hold.by = None;
            }
        }
        self.put_back();
    }

    /// Makes every setting whose hold has ended safe again. One that can't be written now stays on the list for the next
    /// try. Says whether nothing is left to put back.
    pub fn put_back(&mut self) -> bool {
        let before = self.held.len();
        let sys = &self.sys;
        self.held.retain(|hold| {
            if hold.by.is_some() {
                return true;
            }
            let done = make_safe(sys, hold);
            if let Err(error) = &done {
                eprintln!("hardware helper: couldn't put {} back: {error}", hold.path);
            }
            done.is_err()
        });
        if self.held.len() != before {
            self.save_ended();
        }
        self.held.iter().all(|hold| hold.by.is_some())
    }
}

/// What a hold that wasn't released leaves behind: the fans on automatic without Cooler Boost, whatever they were, and
/// the CPU's limits as they were.
fn make_safe(sys: &Path, hold: &Hold) -> Result<(), Error> {
    if hold.path == policy::COOLER_BOOST {
        let (boost, off) = policy::setting(sys, &hold.path, "off").map_err(Error::Failed)?;
        write(&boost, &off)?;
        // A laptop whose driver has no fan modes only ever had the boost to undo.
        return match policy::setting(sys, policy::FAN_MODE, "auto") {
            Ok((fans, auto)) => write(&fans, &auto),
            Err(_) => Ok(()),
        };
    }
    let file = policy::holdable(sys, &hold.path)
        .ok_or_else(|| Error::Failed("that setting can't be held".to_owned()))?;
    write(&file, &hold.prior)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::policy::{COOLER_BOOST, FAN_MODE, POWER_LIMITS, TCC_OFFSET};
    use std::fs;

    /// A made-up /sys and state file, removed when the test ends.
    pub struct Fake {
        pub root: PathBuf,
    }

    impl Fake {
        pub fn new(name: &str) -> Fake {
            let root = std::env::temp_dir().join(format!(
                "autark-hw-helper-holds-{name}-{}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&root);
            let fake = Fake { root };
            fs::create_dir_all(fake.root.join("state")).unwrap();
            for (path, value) in [
                (COOLER_BOOST, "off\n"),
                (FAN_MODE, "silent\n"),
                (
                    "/sys/devices/platform/msi-ec/available_fan_modes",
                    "auto silent advanced\n",
                ),
                (TCC_OFFSET, "3\n"),
                (POWER_LIMITS[0], "120000000\n"),
                (POWER_LIMITS[1], "120000000\n"),
            ] {
                fs::create_dir_all(fake.at(path).parent().unwrap()).unwrap();
                fake.put(path, value);
            }
            fake
        }

        pub fn sys(&self) -> PathBuf {
            self.root.join("sys")
        }

        pub fn state(&self) -> PathBuf {
            self.root.join("state/holds")
        }

        fn at(&self, path: &str) -> PathBuf {
            self.root.join(path.trim_start_matches('/'))
        }

        pub fn put(&self, path: &str, value: &str) {
            fs::write(self.at(path), value).unwrap();
        }

        pub fn get(&self, path: &str) -> String {
            fs::read_to_string(self.at(path)).unwrap().trim().to_owned()
        }

        fn open(&self) -> Holds {
            Holds::open(&self.sys(), &self.state())
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn a_released_hold_goes_back_to_what_was_there_before() {
        let fake = Fake::new("release");
        let mut holds = fake.open();
        let now = Instant::now();
        // Cooler Boost was on by hand, and the offset was one the helper itself wouldn't set.
        fake.put(COOLER_BOOST, "on\n");
        for (path, value) in [
            (COOLER_BOOST, "on"),
            (TCC_OFFSET, "10"),
            (POWER_LIMITS[0], "45000000"),
        ] {
            holds.hold(":1.5", path, value, now).unwrap();
            assert_eq!(fake.get(path), value);
        }
        // Going down and up the ladder keeps the first value as the one to go back to.
        for watts in ["25000000", "35000000"] {
            holds.hold(":1.5", POWER_LIMITS[0], watts, now).unwrap();
            assert_eq!(fake.get(POWER_LIMITS[0]), watts);
        }
        assert_eq!(holds.holders(), [":1.5"]);
        for (path, before) in [
            (COOLER_BOOST, "on"),
            (TCC_OFFSET, "3"),
            (POWER_LIMITS[0], "120000000"),
        ] {
            holds.release(":1.5", path).unwrap();
            assert_eq!(fake.get(path), before);
        }
        // The hand-picked fan mode was left alone, and there's nothing left to put back.
        assert_eq!(fake.get(FAN_MODE), "silent");
        assert!(holds.holders().is_empty());
        assert!(!fake.state().exists());
        // Releasing what isn't held is no error: the hold may have lapsed a moment ago.
        holds.release(":1.5", COOLER_BOOST).unwrap();
    }

    #[test]
    fn a_lease_that_lapses_goes_to_what_is_safe() {
        let fake = Fake::new("lease");
        let mut holds = fake.open();
        let start = Instant::now();
        fake.put(COOLER_BOOST, "on\n");
        holds.hold(":1.5", COOLER_BOOST, "on", start).unwrap();
        holds.hold(":1.5", TCC_OFFSET, "10", start).unwrap();
        holds
            .hold(":1.5", POWER_LIMITS[1], "35000000", start)
            .unwrap();
        // Asking again for one of them renews that one only.
        let later = start + Duration::from_secs(90);
        holds.hold(":1.5", TCC_OFFSET, "10", later).unwrap();
        holds.end(start + LEASE - Duration::from_secs(1), &[]);
        assert_eq!(fake.get(COOLER_BOOST), "on");
        assert_eq!(fake.get(POWER_LIMITS[1]), "35000000");
        holds.end(start + LEASE, &[]);
        assert_eq!(fake.get(COOLER_BOOST), "off");
        assert_eq!(fake.get(FAN_MODE), "auto");
        assert_eq!(fake.get(POWER_LIMITS[1]), "120000000");
        assert_eq!(fake.get(TCC_OFFSET), "10");
        holds.end(later + LEASE, &[]);
        assert_eq!(fake.get(TCC_OFFSET), "3");
        assert!(holds.holders().is_empty());
        assert!(!fake.state().exists());
    }

    #[test]
    fn a_caller_that_left_the_bus_loses_its_holds_and_no_one_elses() {
        let fake = Fake::new("gone");
        let mut holds = fake.open();
        let now = Instant::now();
        holds.hold(":1.5", COOLER_BOOST, "on", now).unwrap();
        holds.hold(":1.6", TCC_OFFSET, "10", now).unwrap();
        holds.end(now, &[":1.5".to_owned()]);
        assert_eq!(fake.get(COOLER_BOOST), "off");
        assert_eq!(fake.get(TCC_OFFSET), "10");
        assert_eq!(holds.holders(), [":1.6"]);
    }

    #[test]
    fn a_hold_is_its_callers_alone() {
        let fake = Fake::new("owner");
        let mut holds = fake.open();
        let now = Instant::now();
        holds.hold(":1.5", COOLER_BOOST, "on", now).unwrap();
        assert_eq!(holds.holders(), [":1.5"]);
        assert!(holds.hold(":1.6", COOLER_BOOST, "off", now).is_err());
        assert!(holds.release(":1.6", COOLER_BOOST).is_err());
        assert_eq!(fake.get(COOLER_BOOST), "on");
        assert_eq!(holds.holders(), [":1.5"]);
    }

    #[test]
    fn renewing_a_hold_does_not_write_over_a_change_made_by_hand() {
        let fake = Fake::new("renew");
        let mut holds = fake.open();
        let now = Instant::now();
        holds.hold(":1.5", COOLER_BOOST, "on", now).unwrap();
        fake.put(COOLER_BOOST, "off\n");
        holds.hold(":1.5", COOLER_BOOST, "on", now).unwrap();
        assert_eq!(fake.get(COOLER_BOOST), "off");
    }

    #[test]
    fn a_setting_changed_through_the_helper_is_no_longer_held() {
        let fake = Fake::new("forget");
        let mut holds = fake.open();
        let now = Instant::now();
        holds.hold(":1.5", COOLER_BOOST, "on", now).unwrap();
        holds.hold(":1.5", TCC_OFFSET, "10", now).unwrap();
        fake.put(TCC_OFFSET, "15\n");
        holds.drop_record(TCC_OFFSET);
        holds.release(":1.5", TCC_OFFSET).unwrap();
        holds.end(now + LEASE, &[]);
        assert_eq!(fake.get(TCC_OFFSET), "15");
        assert_eq!(fake.get(COOLER_BOOST), "off");
        assert!(!fake.state().exists());
    }

    #[test]
    fn a_change_made_by_hand_stays_once_its_hold_is_let_go() {
        let fake = Fake::new("let-go");
        let mut holds = fake.open();
        let now = Instant::now();
        for (path, value, by_hand) in [
            (COOLER_BOOST, "on", "off"),
            (TCC_OFFSET, "10", "7"),
            (POWER_LIMITS[0], "25000000", "55000000"),
        ] {
            holds.hold(":1.5", path, value, now).unwrap();
            fake.put(path, &format!("{by_hand}\n"));
        }
        holds
            .hold(":1.5", POWER_LIMITS[1], "25000000", now)
            .unwrap();
        for path in [COOLER_BOOST, TCC_OFFSET, POWER_LIMITS[0]] {
            holds.let_go(":1.5", path).unwrap();
        }
        // The one still held is the only one on record, for the lease and for a helper that starts again.
        let saved = fs::read_to_string(fake.state()).unwrap();
        assert_eq!(saved, format!("{}\t120000000\n", POWER_LIMITS[1]));
        assert!(fake.open().put_back());
        holds.end(now + LEASE, &[]);
        assert!(!fake.state().exists());
        assert!(fake.open().put_back());
        assert_eq!(fake.get(COOLER_BOOST), "off");
        assert_eq!(fake.get(FAN_MODE), "silent");
        assert_eq!(fake.get(TCC_OFFSET), "7");
        assert_eq!(fake.get(POWER_LIMITS[0]), "55000000");
        assert_eq!(fake.get(POWER_LIMITS[1]), "120000000");
        // Nothing held is nothing to let go of: the lease may have run out a moment ago.
        holds.let_go(":1.5", POWER_LIMITS[1]).unwrap();
    }

    #[test]
    fn a_setting_that_is_as_its_hold_left_it_is_not_let_go() {
        let fake = Fake::new("let-go-unchanged");
        let mut holds = fake.open();
        let now = Instant::now();
        for value in ["25000000", "15000000"] {
            holds.hold(":1.5", POWER_LIMITS[0], value, now).unwrap();
            assert!(holds.let_go(":1.5", POWER_LIMITS[0]).is_err());
        }
        // Renewing it changes nothing about that.
        holds
            .hold(":1.5", POWER_LIMITS[0], "15000000", now)
            .unwrap();
        assert!(holds.let_go(":1.5", POWER_LIMITS[0]).is_err());
        assert_eq!(holds.holders(), [":1.5"]);
        holds.end(now + LEASE, &[]);
        assert_eq!(fake.get(POWER_LIMITS[0]), "120000000");
    }

    #[test]
    fn a_value_the_kernel_rounded_does_not_pass_for_a_change() {
        let fake = Fake::new("let-go-rounded");
        let mut holds = fake.open();
        // Power limits come in eighths of a watt.
        holds.read = |file| {
            let microwatts: u64 = read(file)?.parse().unwrap();
            Ok((microwatts / 125_000 * 125_000).to_string())
        };
        let now = Instant::now();
        holds
            .hold(":1.5", POWER_LIMITS[0], "15100000", now)
            .unwrap();
        assert!(holds.let_go(":1.5", POWER_LIMITS[0]).is_err());
        fake.put(POWER_LIMITS[0], "20000000\n");
        holds.let_go(":1.5", POWER_LIMITS[0]).unwrap();
        assert_eq!(fake.get(POWER_LIMITS[0]), "20000000");
    }

    #[test]
    fn a_hold_whose_setting_cannot_be_read_is_not_let_go() {
        let fake = Fake::new("let-go-unreadable");
        let mut holds = fake.open();
        let now = Instant::now();
        holds.hold(":1.5", TCC_OFFSET, "10", now).unwrap();
        // It can't be read now.
        holds.read = |_| Err(Error::Failed("no".to_owned()));
        assert!(holds.let_go(":1.5", TCC_OFFSET).is_err());
        // It couldn't be read when it was set, so there's nothing to compare with.
        holds.hold(":1.5", TCC_OFFSET, "15", now).unwrap();
        holds.read = read;
        fake.put(TCC_OFFSET, "7\n");
        assert!(holds.let_go(":1.5", TCC_OFFSET).is_err());
        assert_eq!(holds.holders(), [":1.5"]);
    }

    #[test]
    fn a_hold_is_let_go_by_its_caller_alone() {
        let fake = Fake::new("let-go-owner");
        let mut holds = fake.open();
        holds
            .hold(":1.5", TCC_OFFSET, "10", Instant::now())
            .unwrap();
        fake.put(TCC_OFFSET, "7\n");
        assert!(holds.let_go(":1.6", TCC_OFFSET).is_err());
        assert_eq!(holds.holders(), [":1.5"]);
    }

    #[test]
    fn a_hold_whose_record_cannot_be_removed_is_not_let_go() {
        let fake = Fake::new("let-go-record");
        let mut holds = fake.open();
        holds
            .hold(":1.5", TCC_OFFSET, "10", Instant::now())
            .unwrap();
        fake.put(TCC_OFFSET, "7\n");
        // A folder in the record's place: it can't be removed as a file.
        fs::remove_file(fake.state()).unwrap();
        fs::create_dir(fake.state()).unwrap();
        assert!(holds.let_go(":1.5", TCC_OFFSET).is_err());
        assert_eq!(holds.holders(), [":1.5"]);
    }

    #[test]
    fn a_record_that_went_before_letting_go_failed_is_written_again() {
        use std::os::unix::fs::PermissionsExt;
        let fake = Fake::new("let-go-again");
        let folder = fake.root.join("state");
        let mut holds = fake.open();
        let now = Instant::now();
        holds.hold(":1.5", COOLER_BOOST, "on", now).unwrap();
        holds.hold(":1.5", TCC_OFFSET, "10", now).unwrap();
        let before = fs::read_to_string(fake.state()).unwrap();
        fake.put(TCC_OFFSET, "7\n");
        // The new record can be put in its place, but the folder can't be opened to be synced.
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o300)).unwrap();
        let root = fs::File::open(&folder).is_ok();
        let gone = holds.let_go(":1.5", TCC_OFFSET);
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
        if root {
            return; // root opens it all the same
        }
        assert!(gone.is_err());
        assert_eq!(fs::read_to_string(fake.state()).unwrap(), before);
    }

    #[test]
    fn a_power_limit_is_never_raised_above_what_it_was() {
        let fake = Fake::new("raise");
        let mut holds = fake.open();
        let now = Instant::now();
        fake.put(POWER_LIMITS[0], "35000000\n");
        assert!(
            holds
                .hold(":1.5", POWER_LIMITS[0], "45000000", now)
                .is_err()
        );
        assert_eq!(fake.get(POWER_LIMITS[0]), "35000000");
        assert!(holds.holders().is_empty());
        assert!(!fake.state().exists());
        holds
            .hold(":1.5", POWER_LIMITS[0], "25000000", now)
            .unwrap();
        // Measured against what it was before the hold, not against the step it's on.
        holds
            .hold(":1.5", POWER_LIMITS[0], "35000000", now)
            .unwrap();
        assert!(
            holds
                .hold(":1.5", POWER_LIMITS[0], "45000000", now)
                .is_err()
        );
        assert_eq!(fake.get(POWER_LIMITS[0]), "35000000");
    }

    #[test]
    fn what_was_held_survives_a_restart_and_is_put_back() {
        let fake = Fake::new("restart");
        let now = Instant::now();
        let mut holds = fake.open();
        holds.hold(":1.5", COOLER_BOOST, "on", now).unwrap();
        holds.hold(":1.5", TCC_OFFSET, "10", now).unwrap();
        holds
            .hold(":1.5", POWER_LIMITS[0], "25000000", now)
            .unwrap();
        // The helper is killed: nothing of it runs again.
        drop(holds);
        assert_eq!(fake.get(COOLER_BOOST), "on");
        let mut next = fake.open();
        assert!(next.holders().is_empty());
        assert!(next.put_back());
        assert_eq!(fake.get(COOLER_BOOST), "off");
        assert_eq!(fake.get(FAN_MODE), "auto");
        assert_eq!(fake.get(TCC_OFFSET), "3");
        assert_eq!(fake.get(POWER_LIMITS[0]), "120000000");
        assert!(!fake.state().exists());
        assert!(fake.open().put_back());
    }

    #[test]
    fn a_setting_that_cannot_be_put_back_yet_is_kept_for_the_next_try() {
        let fake = Fake::new("owed");
        let now = Instant::now();
        let ec = fake.sys().join("devices/platform/msi-ec");
        let away = fake.root.join("away");
        let mut holds = fake.open();
        holds.hold(":1.5", COOLER_BOOST, "on", now).unwrap();
        holds.hold(":1.5", TCC_OFFSET, "10", now).unwrap();
        drop(holds);
        // At boot the laptop's own driver may not be loaded yet.
        fs::rename(&ec, &away).unwrap();
        let mut next = fake.open();
        assert!(!next.put_back());
        assert_eq!(fake.get(TCC_OFFSET), "3");
        assert!(!ec.exists());
        assert!(fake.state().exists());
        fs::rename(&away, &ec).unwrap();
        next.end(now, &[]);
        assert_eq!(fake.get(COOLER_BOOST), "off");
        assert!(!fake.state().exists());
    }

    #[test]
    fn a_laptop_without_fan_modes_still_gets_its_boost_undone() {
        let fake = Fake::new("no-fan-mode");
        let now = Instant::now();
        fs::remove_file(fake.at(FAN_MODE)).unwrap();
        let mut holds = fake.open();
        holds.hold(":1.5", COOLER_BOOST, "on", now).unwrap();
        holds.end(now + LEASE, &[]);
        assert_eq!(fake.get(COOLER_BOOST), "off");
        assert!(!fake.at(FAN_MODE).exists());
        assert!(!fake.state().exists());
    }

    #[test]
    fn a_value_still_owed_is_the_one_a_new_hold_goes_back_to() {
        let fake = Fake::new("owed-again");
        let now = Instant::now();
        let mut holds = fake.open();
        holds.hold(":1.5", TCC_OFFSET, "10", now).unwrap();
        drop(holds);
        let mut next = fake.open();
        next.hold(":1.6", TCC_OFFSET, "15", now).unwrap();
        next.release(":1.6", TCC_OFFSET).unwrap();
        assert_eq!(fake.get(TCC_OFFSET), "3");
    }

    #[test]
    fn nothing_is_held_when_what_was_there_cannot_be_saved() {
        let fake = Fake::new("no-state");
        let mut holds = fake.open();
        fs::remove_dir_all(fake.root.join("state")).unwrap();
        assert!(
            holds
                .hold(":1.5", COOLER_BOOST, "on", Instant::now())
                .is_err()
        );
        assert_eq!(fake.get(COOLER_BOOST), "off");
        assert!(holds.holders().is_empty());
    }

    #[test]
    fn a_setting_the_firmware_refuses_is_not_held() {
        use std::os::unix::fs::PermissionsExt;
        let fake = Fake::new("refused");
        let file = fake.at(TCC_OFFSET);
        fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();
        if fs::OpenOptions::new().write(true).open(&file).is_ok() {
            return; // root writes it all the same
        }
        let mut holds = fake.open();
        assert!(
            holds
                .hold(":1.5", TCC_OFFSET, "10", Instant::now())
                .is_err()
        );
        assert!(holds.holders().is_empty());
        assert!(!fake.state().exists());
    }

    #[test]
    fn a_state_file_cannot_name_a_file_that_is_not_held() {
        let fake = Fake::new("state");
        fake.put("/sys/other", "1\n");
        fs::write(
            fake.state(),
            format!("/sys/other\t0\nrubbish\n{TCC_OFFSET}\t\n{COOLER_BOOST}\toff\n"),
        )
        .unwrap();
        fake.put(COOLER_BOOST, "on\n");
        assert!(fake.open().put_back());
        assert_eq!(fake.get("/sys/other"), "1");
        assert_eq!(fake.get(TCC_OFFSET), "3");
        assert_eq!(fake.get(COOLER_BOOST), "off");
    }
}
