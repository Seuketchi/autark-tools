//! Deleting what a plan found, or saying what would be deleted. Everything is checked again at the moment of deleting:
//! the plan may be old, and the folder may have changed since.
//!
//! Rules that hold here, whatever the plan or the caller says:
//! - An ASK item is deleted only if its id is in the [`Confirmed`] set the caller was given by the owner.
//! - A target that `never` refuses, a link, a tree that holds a git repository or keys, a tree that changed since it was
//!   listed and one that is no longer the one listed are all refused.
//! - A dry run deletes nothing, and says what a real run would.
//! - Every outcome is appended to the log.

use std::collections::HashSet;
use std::io::Write;
use std::path::Path;

use crate::fsx::Root;
use crate::plan::{Env, Item, Removal, Runner, Tier};

/// The ids of the ASK items the owner confirmed one by one. Only the owner's choice makes one.
#[derive(Clone, Debug, Default)]
pub struct Confirmed(HashSet<String>);

impl Confirmed {
    pub fn none() -> Self {
        Self::default()
    }

    pub fn of(ids: impl IntoIterator<Item = String>) -> Self {
        Self(ids.into_iter().collect())
    }

    fn has(&self, id: &str) -> bool {
        self.0.contains(id)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Result {
    Removed(u64),
    WouldRemove(u64),
    Refused(String),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub id: String,
    pub label: String,
    pub tier: Tier,
    pub result: Result,
}

impl Outcome {
    /// Disk space freed (or that would be).
    pub fn bytes(&self) -> u64 {
        match self.result {
            Result::Removed(bytes) | Result::WouldRemove(bytes) => bytes,
            _ => 0,
        }
    }
}

/// Deletes `items` (or, with `dry_run`, only says so), and logs each outcome.
pub fn execute(
    env: &Env,
    items: &[&Item],
    confirmed: &Confirmed,
    dry_run: bool,
    runner: &dyn Runner,
) -> Vec<Outcome> {
    let outcomes: Vec<Outcome> = items
        .iter()
        .map(|item| Outcome {
            id: item.id.clone(),
            label: item.label.clone(),
            tier: item.tier,
            result: one(env, item, confirmed, dry_run, runner),
        })
        .collect();
    log(env, &outcomes, dry_run);
    outcomes
}

fn one(
    env: &Env,
    item: &Item,
    confirmed: &Confirmed,
    dry_run: bool,
    runner: &dyn Runner,
) -> Result {
    if item.tier == Tier::Ask && !confirmed.has(&item.id) {
        return Result::Refused("it needs a confirm for this item".into());
    }
    match &item.removal {
        Removal::Command(argv) => {
            // Only the owner's say-so runs a tool of theirs.
            if item.tier != Tier::Ask {
                return Result::Refused("a command is never automatic".into());
            }
            if dry_run {
                return Result::WouldRemove(item.bytes);
            }
            match runner.run(argv) {
                Ok(_) => Result::Removed(item.bytes),
                Err(err) => Result::Failed(err.to_string()),
            }
        }
        Removal::Targets(targets) => {
            // All the checks first, so that a refusal leaves every part of the item in place.
            let mut roots = Vec::new();
            for target in targets {
                if let Some(reason) = env.refuse(&target.path()) {
                    return Result::Refused(reason.into());
                }
                // The folder must still be where it was: no link has been put in its path since.
                if std::fs::canonicalize(&target.root).ok().as_deref()
                    != Some(target.root.as_path())
                {
                    return Result::Refused("its folder moved or is now a link".into());
                }
                let root = match Root::open(&target.root) {
                    Ok(root) => root,
                    Err(err) => return Result::Failed(err.to_string()),
                };
                let scan = match root.scan(&target.name) {
                    Ok(scan) => scan,
                    Err(err) => return Result::Failed(err.to_string()),
                };
                if let Some(reason) = scan.forbidden {
                    return Result::Refused(reason);
                }
                if item.min_age > 0 && env.now_secs() - scan.newest < item.min_age {
                    return Result::Refused("it changed since it was listed".into());
                }
                roots.push(root);
            }
            if dry_run {
                return Result::WouldRemove(item.bytes);
            }
            let mut freed = 0;
            for (target, root) in targets.iter().zip(&roots) {
                match root.remove(&target.name, Some(target.ident)) {
                    Ok(bytes) => freed += bytes,
                    Err(err) => {
                        return Result::Failed(format!("{}: {err}", target.path().display()));
                    }
                }
            }
            Result::Removed(freed)
        }
    }
}

fn clean(text: &str) -> String {
    text.replace(['\n', '\t', '\r'], " ")
}

/// The log is rotated to `reclaim.log.1` when it passes this size.
pub const LOG_LIMIT: u64 = 1 << 20;

/// Opens the log for appending without following a link at its name, after rotating it if it has grown. A log that is a
/// link is an error, not a way to write somewhere else.
fn open_log(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    if std::fs::symlink_metadata(path).is_ok_and(|meta| meta.len() > LOG_LIMIT) {
        let mut old = path.as_os_str().to_owned();
        old.push(".1");
        std::fs::rename(path, old)?;
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path)
}

/// Whether a real run may go ahead. The contract is read from files the user can edit, and a file that cannot be read is
/// left out whole, which can lift limits it set, so with any problem in them nothing is deleted. Returns whether to
/// apply, and a line to log if it was held back.
pub fn may_apply(wanted: bool, problems: &[String]) -> (bool, Option<String>) {
    if wanted && !problems.is_empty() {
        let note = format!(
            "held back to a dry run: the contract has {} problem(s): {}",
            problems.len(),
            problems.join("; ")
        );
        return (false, Some(note));
    }
    (wanted, None)
}

/// Adds a line of its own to the log.
pub fn note(env: &Env, text: &str) {
    let write = || -> std::io::Result<()> {
        let mut file = open_log(&env.log)?;
        writeln!(file, "{}\tnote\t{}", env.now_secs(), clean(text))
    };
    if let Err(err) = write() {
        eprintln!("reclaim: writing {}: {err}", env.log.display());
    }
}

/// One line per outcome in `reclaim.log`: time, mode, tier, id, bytes, what happened, what.
fn log(env: &Env, outcomes: &[Outcome], dry_run: bool) {
    if outcomes.is_empty() {
        return;
    }
    let write = || -> std::io::Result<()> {
        let mut file = open_log(&env.log)?;
        for outcome in outcomes {
            let (what, detail) = match &outcome.result {
                Result::Removed(_) => ("removed", String::new()),
                Result::WouldRemove(_) => ("would-remove", String::new()),
                Result::Refused(reason) => ("refused", reason.clone()),
                Result::Failed(reason) => ("failed", reason.clone()),
            };
            writeln!(
                file,
                "{}\t{}\t{}\t{}\t{}\t{what}\t{}\t{}",
                env.now_secs(),
                if dry_run { "dry-run" } else { "run" },
                outcome.tier.name(),
                clean(&outcome.id),
                outcome.bytes(),
                clean(&outcome.label),
                clean(&detail),
            )?;
        }
        Ok(())
    };
    if let Err(err) = write() {
        eprintln!("reclaim: writing {}: {err}", env.log.display());
    }
}
