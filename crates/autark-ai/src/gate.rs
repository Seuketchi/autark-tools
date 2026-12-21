//! The Gate: nothing that changes the laptop runs because a caller asked. Kith (or the MCP server, or anything
//! else) proposes typed catalog actions, a fact to remember or a task (an [`Offer`]); the Gate keeps them here, in this process, under a random id, and draws
//! the card text itself from the typed actions. Only the shell's UI may approve, and the Gate checks that from the
//! kernel (see [`Approvers`]). An approved proposal runs once and is gone, so there is nothing to steal, forge or
//! replay: no token ever leaves the process. Every proposal, approval, refusal and result is recorded.
//!
//! An approver must be all of these, as the kernel says (see [`Approvers::check`]):
//!
//! - running as you, in this process's mount namespace, and not in Kith's `app-autark-kith-*` cage;
//! - running the very file of `/usr/bin/autark-launcher`, `-dock`, `-notifyd` or `-bar` (same device and inode),
//!   owned by root and writable by no one else. `~/.local/bin`'s copies count only with `[gate] dev_local_bin`;
//! - **in your login session's scope**, `/user.slice/user-<uid>.slice/session-<n>.scope`, which is owned by root, so
//!   nothing running as you can move into it. The compositor must start the four UI programs itself (its
//!   autostart, not `autark-launch`, and not as systemd units), and must start everything else (the terminal, other
//!   apps) through `autark-launch` into `app.slice`, or those could approve too.
//!
//! Files reach Kith the same way (K4): the shell's UI opens the file you pick and hands the open file here
//! ([`Gate::hand`]); the Gate keeps it under a random grant for ten minutes, and Kith takes it once
//! ([`Gate::take_grant`]): on `kith-gate.sock` as a sealed copy in memory, never the file's own descriptor and never a
//! path. A file is handed for the answer the launcher asked for or for Kith itself, and neither takes the other's.
//! The launcher hands a file for Kith itself when you press Ctrl+K on it (K4b). Handing, taking and expiry are recorded too.
//!
//! The sockets that reach it are in `sockets`; the design is `docs/research/kith-os-enforcement.md` in autark,
//! sections 4.2, 4.3 and 5.

use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::sync::Mutex;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::peer::Peer;
use crate::route::Action;

/// How long a proposal waits for you.
pub const LIFETIME: Duration = Duration::from_secs(60);

/// How many proposals one source may have waiting. More are refused, so the UI isn't flooded.
pub const PER_SOURCE: usize = 5;

/// The most actions one proposal may hold.
const ACTIONS_MAX: usize = 8;

/// The most characters of a proposer's reason that are kept.
pub const REASON_MAX: usize = 300;

/// How many records are kept in memory, newest last. Each one also goes to the call log.
const RECORDS_KEPT: usize = 256;

/// How many used, denied or expired ids are remembered, to say why a late approval is refused.
const CLOSED_KEPT: usize = 64;

/// How long a file handed to Kith waits to be taken.
pub const GRANT_LIFETIME: Duration = Duration::from_secs(10 * 60);

/// How many handed files may wait at once. More are refused.
const GRANTS_MAX: usize = 32;

/// The shell's UI: the programs that show a card and may approve it.
pub const UI: [&str; 4] = [
    "autark-launcher",
    "autark-dock",
    "autark-notifyd",
    "autark-bar",
];

/// What the ledger and standard error say while `[gate] dev_local_bin` is on.
pub const DEV_LOCAL_BIN: &str = "[gate] dev_local_bin is on: the shell's UI in ~/.local/bin approves, a file anything running as you can replace";

/// The start of the name of Kith's cage, an `app-autark-kith-<random>.scope`.
pub const CAGE: &str = "app-autark-kith-";

/// Who may approve, checked against a [`Peer`] the kernel described.
pub struct Approvers {
    /// The programs, as full paths. Each must be owned by root and writable by no one else, and the approver must
    /// run that very file: the device and inode of its `/proc/<pid>/exe`, not the name. A UI upgraded while it runs
    /// runs a file that isn't at the path any more, so it approves again once restarted.
    pub programs: Vec<String>,
    /// Programs you can write to, matched by file the same way but with no owner rule: `~/.local/bin`'s, only with
    /// `[gate] dev_local_bin = true`, for development. Anything running as you could replace them.
    pub user_programs: Vec<String>,
    /// Whether the approver must be in the root-owned cgroup of a login session,
    /// `/user.slice/user-<uid>.slice/session-<n>.scope`, which the compositor and the shell start in. A process
    /// running as you can move itself around inside `user@<uid>.service`, but not into that scope. So the shell's
    /// UI must be started by the compositor itself, not through `autark-launch` or as a systemd unit.
    pub session_scope: bool,
    /// A cgroup with a part that starts with this is Kith's cage, which never approves.
    pub cage: String,
    pub uid: u32,
    /// The mount namespace the approver must share: this process's. `None` if it couldn't be read, and then
    /// nobody approves.
    pub mount_ns: Option<(u64, u64)>,
}

/// How an approver was trusted.
#[derive(Debug, PartialEq, Eq)]
pub enum Trusted {
    /// A root-owned program.
    Installed,
    /// A program you can write to, through `[gate] dev_local_bin`.
    Development,
}

impl Approvers {
    /// The shell's UI as installed in `/usr/bin`, and with `dev_local_bin` also as `install.sh` puts it in
    /// `~/.local/bin`.
    pub fn shell(dev_local_bin: bool) -> Self {
        let home = std::env::var("HOME").unwrap_or_default();
        let programs = UI.iter().map(|name| format!("/usr/bin/{name}")).collect();
        let user_programs = if dev_local_bin && !home.is_empty() {
            UI.iter()
                .map(|name| format!("{home}/.local/bin/{name}"))
                .collect()
        } else {
            Vec::new()
        };
        Self {
            programs,
            user_programs,
            session_scope: true,
            cage: CAGE.to_owned(),
            // SAFETY: geteuid has no preconditions.
            uid: unsafe { libc::geteuid() },
            mount_ns: crate::peer::own_mount_ns().ok(),
        }
    }

    /// Whether `peer` may approve or deny, and if not, why not.
    pub fn check(&self, peer: &Peer) -> Result<Trusted, String> {
        if peer.uid != self.uid {
            return Err(format!("the approver runs as uid {}", peer.uid));
        }
        if peer
            .cgroup
            .split('/')
            .any(|part| !self.cage.is_empty() && part.starts_with(&self.cage))
        {
            return Err("the approver is in Kith's cage".to_owned());
        }
        if self.mount_ns.is_none_or(|ours| ours != peer.mount_ns) {
            return Err("the approver isn't in this mount namespace".to_owned());
        }
        let trusted = self.runs(peer)?;
        if self.session_scope && !in_session_scope(&peer.cgroup, self.uid) {
            return Err(format!(
                "the approver isn't in your login session's scope but in {}",
                peer.cgroup
            ));
        }
        Ok(trusted)
    }

    /// Whether `peer` runs one of the programs, the very file.
    fn runs(&self, peer: &Peer) -> Result<Trusted, String> {
        use std::os::unix::fs::MetadataExt;
        let file = |path: &String| {
            std::fs::metadata(path)
                .ok()
                .filter(|metadata| crate::peer::identity(metadata) == peer.exe_file)
        };
        for path in &self.programs {
            if let Some(metadata) = file(path) {
                if metadata.uid() != 0 || metadata.mode() & 0o022 != 0 {
                    return Err(format!(
                        "{path} isn't owned by root and closed to everyone else"
                    ));
                }
                return Ok(Trusted::Installed);
            }
        }
        if self.user_programs.iter().any(|path| file(path).is_some()) {
            return Ok(Trusted::Development);
        }
        Err(format!("{} isn't the shell's UI", peer.program()))
    }
}

/// Whether `cgroup` is `/user.slice/user-<uid>.slice/session-<n>.scope` and owned by root.
fn in_session_scope(cgroup: &str, uid: u32) -> bool {
    let parts: Vec<&str> = cgroup.split('/').collect();
    let slice = format!("user-{uid}.slice");
    let shaped = matches!(parts.as_slice(), ["", "user.slice", user, scope]
        if *user == slice
            && scope
                .strip_prefix("session-")
                .and_then(|rest| rest.strip_suffix(".scope"))
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphanumeric())));
    shaped
        && std::os::unix::fs::MetadataExt::uid(&match std::fs::metadata(format!(
            "/sys/fs/cgroup{cgroup}"
        )) {
            Ok(metadata) => metadata,
            Err(_) => return false,
        }) == 0
}

/// What a proposal offers: catalog actions, a fact for `memory.toml`, or a task with its timer.
#[derive(Clone, Debug, PartialEq)]
pub enum Offer {
    Actions(Vec<Action>),
    Remember(String),
    Task(Box<crate::tasks::Task>),
}

/// The most characters of a fact that are kept.
pub const FACT_MAX: usize = crate::memory::FACT_MAX;

/// How a proposal ended, for the one who proposed it.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// Approved and run: each chosen action's outcome, empty for done. `None` for one you left unticked.
    Ran(Vec<Option<String>>),
    Denied,
    Expired,
}

/// One event, as the ledger keeps it.
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    /// `proposed`, `approved`, `refused`, `denied`, `expired` or `result`; for a file handed to Kith, `handed`,
    /// `taken`, `undelivered`, `note` (delivered, but not the end of its reply line), `revoked` (taken back by the
    /// shell's UI before Kith took it) or `expired`.
    pub event: &'static str,
    /// The proposal's id, or empty for a refusal before there was one.
    pub id: String,
    /// Who proposed or approved: a cgroup, a program, a bus name.
    pub who: String,
    pub detail: String,
}

/// A proposal waiting for you.
struct Pending {
    id: String,
    source: String,
    offer: Offer,
    expires: Instant,
    /// The conversation entry that shows it, once there is one.
    entry: u64,
    tell: mpsc::Sender<Outcome>,
}

/// What `propose` gives back.
pub struct Proposed {
    pub id: String,
    /// What it offers, as kept: a fact cleaned, a task checked.
    pub offer: Offer,
    /// The card's lines, one per action, drawn here from the typed actions.
    pub card: Vec<String>,
    /// Gets the outcome once.
    pub outcome: mpsc::Receiver<Outcome>,
}

/// An approved proposal, taken out of the Gate to run.
#[derive(Debug)]
pub struct Taken {
    pub source: String,
    /// What it offers. For actions, `chosen` says which run.
    pub offer: Offer,
    pub chosen: Vec<usize>,
    pub entry: u64,
    tell: mpsc::Sender<Outcome>,
}

impl Taken {
    /// Tells the proposer how it went.
    pub fn tell(&self, outcome: Outcome) {
        let _ = self.tell.send(outcome);
    }
}

/// A file the shell's UI handed for Kith, waiting to be taken.
struct Grant {
    id: String,
    name: String,
    audience: Audience,
    /// Opened again here, read-only, from what the UI handed: Kith gets a description of its own.
    file: std::fs::File,
    bytes: u64,
    expires: Instant,
    /// The program that handed it.
    by: String,
}

/// Who a handed file is for: the answer the launcher asked for (`ChatAnswer`, `AskFiles`), or Kith itself on
/// `kith-gate.sock`. Neither takes the other's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Audience {
    Answer,
    Kith,
}

impl Audience {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Answer => "answer",
            Self::Kith => "kith",
        }
    }
}

/// A file Kith took that is on its way: the program that handed it, and the one that took it back meanwhile, if
/// any.
struct Taking {
    id: String,
    by: String,
    revoked_by: Option<String>,
}

/// A handed file that was taken: the Gate's own read-only descriptor of it, for the taker to read or copy.
pub struct TakenFile(Grant);

impl TakenFile {
    pub fn grant(&self) -> &str {
        &self.0.id
    }

    pub fn name(&self) -> &str {
        &self.0.name
    }

    pub fn file(&self) -> &std::fs::File {
        &self.0.file
    }
}

/// A handed file, as its audience is told of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Handed {
    pub grant: String,
    /// As the UI showed it: `~/notes/todo.md`.
    pub name: String,
    pub bytes: u64,
}

#[derive(Default)]
struct State {
    pending: Vec<Pending>,
    grants: Vec<Grant>,
    /// Places held for hands being recorded.
    reserved: usize,
    /// Ids that are gone, and why.
    closed: VecDeque<(String, &'static str)>,
    /// Files Kith took that aren't delivered yet, nor given back.
    taking: Vec<Taking>,
    records: VecDeque<Record>,
    /// Conversation entries of proposals that expired while the Gate looked for another, not yet given by `prune`.
    unshown: Vec<u64>,
    /// Refusals from each source in the second since its last one went to the ledger, not yet written there.
    folded: HashMap<String, Folded>,
}

/// Refusals from one source, folded into one ledger entry a second.
struct Folded {
    since: Instant,
    count: u32,
    id: String,
    reason: String,
}

/// How long refusals from one source are folded together in the ledger.
const FOLD: Duration = Duration::from_secs(1);

pub struct Gate {
    /// Replaced when ai.toml changes.
    approvers: std::sync::RwLock<Approvers>,
    state: Mutex<State>,
    /// Where each record goes: journald.
    ledger: std::sync::RwLock<crate::ledger::Ledger>,
    /// Added to the clock, so a test can let a minute pass.
    #[cfg(test)]
    pub skew: Mutex<Duration>,
}

impl Gate {
    pub fn new(approvers: Approvers) -> Self {
        Self {
            approvers: std::sync::RwLock::new(approvers),
            state: Mutex::default(),
            ledger: std::sync::RwLock::new(crate::ledger::Ledger::journal()),
            #[cfg(test)]
            skew: Mutex::default(),
        }
    }

    fn now(&self) -> Instant {
        #[cfg(test)]
        {
            Instant::now() + *self.skew.lock().unwrap_or_else(|p| p.into_inner())
        }
        #[cfg(not(test))]
        Instant::now()
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Takes who may approve from a changed ai.toml.
    pub fn set_approvers(&self, approvers: Approvers) {
        *self
            .approvers
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = approvers;
    }

    /// Whether `peer` may approve or deny. A refusal is recorded, and so is an approver trusted only through
    /// `[gate] dev_local_bin`, which also goes to standard error every time.
    pub fn approver(&self, peer: &Peer) -> Result<(), String> {
        let checked = self
            .approvers
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .check(peer);
        match checked {
            Ok(Trusted::Installed) => Ok(()),
            Ok(Trusted::Development) => {
                eprintln!(
                    "ai: WARNING: {} approves only because [gate] dev_local_bin is on; anything running as you can replace it",
                    peer.program()
                );
                self.record("warning", "", peer.program(), DEV_LOCAL_BIN);
                Ok(())
            }
            Err(why) => {
                self.record("refused", "", peer.program(), &why);
                Err(why)
            }
        }
    }

    /// Keeps `offer` from `source` (who the kernel says proposed it) until you answer or it expires.
    pub fn propose(&self, source: &str, offer: Offer, reason: &str) -> Result<Proposed, String> {
        let refuse = |why: String| {
            self.record("refused", "", source, &why);
            Err(why)
        };
        let offer = match offer {
            Offer::Actions(actions) => {
                if actions.is_empty() {
                    return refuse("there are no actions to propose".to_owned());
                }
                if actions.len() > ACTIONS_MAX {
                    return refuse(format!("at most {ACTIONS_MAX} actions go in one proposal"));
                }
                if actions.iter().any(|action| !in_catalog(action)) {
                    return refuse("only the catalog's actions may be proposed".to_owned());
                }
                Offer::Actions(actions)
            }
            Offer::Remember(text) => {
                let text = clean(&text, FACT_MAX);
                if text.is_empty() {
                    return refuse("there's nothing to remember".to_owned());
                }
                Offer::Remember(text)
            }
            // The same rules as a task Kith proposes itself: files under Ask Kith's rules, https pages only.
            Offer::Task(task) => match crate::tasks::check(*task) {
                Ok(task) => Offer::Task(Box::new(task)),
                Err(why) => return refuse(why),
            },
        };
        self.expire();
        let now = self.now();
        let (receiver, id) = {
            let mut state = self.state();
            let waiting = state
                .pending
                .iter()
                .filter(|pending| pending.source == source)
                .count();
            if waiting >= PER_SOURCE {
                drop(state);
                return refuse(format!(
                    "{PER_SOURCE} proposals are waiting for an answer already"
                ));
            }
            let id = random_id().map_err(|err| format!("no random id: {err}"))?;
            let (tell, receiver) = mpsc::channel();
            state.pending.push(Pending {
                id: id.clone(),
                source: source.to_owned(),
                offer: offer.clone(),
                expires: now + LIFETIME,
                entry: 0,
                tell,
            });
            (receiver, id)
        };
        let card = offer_card(&offer);
        let reason = clean(reason, REASON_MAX);
        let offered = match &offer {
            Offer::Actions(actions) => json!({ "actions": actions }),
            Offer::Remember(text) => json!({ "remember": text }),
            Offer::Task(task) => json!({ "task": task }),
        };
        self.record(
            "proposed",
            &id,
            source,
            &json!({ "offer": offered, "card": card, "reason": reason }).to_string(),
        );
        Ok(Proposed {
            id,
            offer,
            card,
            outcome: receiver,
        })
    }

    /// What proposal `id` offers, while it waits; it stays waiting.
    pub fn offer(&self, id: &str) -> Option<Offer> {
        self.expire();
        self.state()
            .pending
            .iter()
            .find(|pending| pending.id == id)
            .map(|pending| pending.offer.clone())
    }

    /// Notes the conversation entry that shows proposal `id`.
    pub fn attach(&self, id: &str, entry: u64) {
        if let Some(pending) = self.state().pending.iter_mut().find(|p| p.id == id) {
            pending.entry = entry;
        }
    }

    /// Takes proposal `id` out to run, once, with the places in it that were chosen (all of them for `None`). The
    /// approver has been checked already. Only the stored actions can run: a place outside them is refused, and so
    /// is an `edit` to actions. A fact or a task takes your edit, which the ledger keeps with the approval, and no
    /// places.
    pub fn take(
        &self,
        id: &str,
        chosen: Option<&[u32]>,
        edit: Option<&Value>,
        approver: &str,
    ) -> Result<Taken, String> {
        self.expire();
        let mut state = self.state();
        let Some(at) = state.pending.iter().position(|pending| pending.id == id) else {
            let why = match state.closed.iter().find(|(closed, _)| closed == id) {
                Some((_, why)) => format!("that proposal {why}"),
                None => "there's no such proposal".to_owned(),
            };
            drop(state);
            self.record("refused", id, approver, &why);
            return Err(why);
        };
        let count = match &state.pending[at].offer {
            Offer::Actions(actions) if edit.is_none() => actions.len(),
            Offer::Actions(_) => {
                drop(state);
                let why = "actions are run as proposed, never edited".to_owned();
                self.record("refused", id, approver, &why);
                return Err(why);
            }
            _ => 1,
        };
        let chosen: Vec<usize> = match chosen {
            None => (0..count).collect(),
            Some(places) => {
                let mut places: Vec<usize> = places.iter().map(|at| *at as usize).collect();
                places.sort_unstable();
                places.dedup();
                places
            }
        };
        if chosen.is_empty() || chosen.iter().any(|place| *place >= count) {
            drop(state);
            let why = "choose among the proposed actions".to_owned();
            self.record("refused", id, approver, &why);
            return Err(why);
        }
        // Taken out while its approval is recorded, so no one else can take it meanwhile; closed only once it is.
        let pending = state.pending.remove(at);
        drop(state);
        let approved = match edit {
            Some(edit) => json!({ "chosen": chosen, "edit": edit }),
            None => json!({ "chosen": chosen }),
        };
        // Nothing runs that the ledger doesn't have: if the approval can't be recorded, the card waits again.
        if let Err(why) = self.must_record("approved", id, approver, &approved.to_string()) {
            let mut state = self.state();
            let at = at.min(state.pending.len());
            state.pending.insert(at, pending);
            return Err(format!("not run, since {why}"));
        }
        close(&mut self.state(), id, "has been approved already");
        Ok(Taken {
            source: pending.source,
            offer: pending.offer,
            chosen,
            entry: pending.entry,
            tell: pending.tell,
        })
    }

    /// You said no to proposal `id`; gives its conversation entry.
    pub fn deny(&self, id: &str, approver: &str) -> Result<u64, String> {
        self.expire();
        let mut state = self.state();
        let Some(at) = state.pending.iter().position(|pending| pending.id == id) else {
            drop(state);
            let why = "there's no such proposal waiting".to_owned();
            self.record("refused", id, approver, &why);
            return Err(why);
        };
        let pending = state.pending.remove(at);
        close(&mut state, id, "was denied");
        drop(state);
        let _ = pending.tell.send(Outcome::Denied);
        self.record("denied", id, approver, "");
        Ok(pending.entry)
    }

    /// Drops the proposals whose minute is up, telling each proposer; gives the conversation entries that showed
    /// them, and those of proposals that expired while the Gate looked for another, so every one is marked passed.
    pub fn prune(&self) -> Vec<u64> {
        self.expire();
        self.expire_grants();
        self.write_folds(false);
        std::mem::take(&mut self.state().unshown)
    }

    /// Drops the proposals whose minute is up, telling each proposer, and keeps their entries for `prune`.
    fn expire(&self) {
        let now = self.now();
        let mut state = self.state();
        let (expired, kept): (Vec<Pending>, Vec<Pending>) = std::mem::take(&mut state.pending)
            .into_iter()
            .partition(|pending| pending.expires <= now);
        state.pending = kept;
        for pending in &expired {
            close(&mut state, &pending.id, "expired");
            if pending.entry != 0 {
                state.unshown.push(pending.entry);
            }
        }
        drop(state);
        for pending in expired {
            let _ = pending.tell.send(Outcome::Expired);
            self.record("expired", &pending.id, &pending.source, "");
        }
    }

    /// Keeps the file `fd` the shell's UI `approver` opened for you, shown as `name`, for `audience` to take: its
    /// grant. Only a regular file is taken, open for reading, and it is opened again here read-only for the Gate's
    /// own reads. The caller has checked that `approver` is the shell's UI.
    pub fn hand(
        &self,
        approver: &str,
        name: &str,
        audience: Audience,
        fd: std::os::fd::OwnedFd,
    ) -> Result<Handed, String> {
        let refused = |why: String| {
            self.record("refused", "", approver, &format!("hand: {why}"));
            why
        };
        let name = clean(name, REASON_MAX);
        autark_common::pick::allowed(&name).map_err(|why| refused(format!("{name}: {why}")))?;
        let file = read_only(fd).map_err(|why| refused(format!("{name}: {why}")))?;
        let bytes = file.metadata().map(|meta| meta.len()).unwrap_or(0);
        self.expire_grants();
        {
            // A place is held while the hand is recorded, so two hands at once can't both take the last one.
            let mut state = self.state();
            if state.grants.len() + state.reserved >= GRANTS_MAX {
                drop(state);
                return Err(refused(format!("{GRANTS_MAX} files are waiting already")));
            }
            state.reserved += 1;
        }
        let recorded = random_id()
            .map_err(|err| refused(format!("no random id: {err}")))
            .and_then(|grant| {
                // Recorded before anyone can know of it: a hand the ledger can't record doesn't happen.
                self.must_record(
                    "handed",
                    &grant,
                    approver,
                    &format!("{name} ({bytes} bytes) for {}", audience.as_str()),
                )
                .map(|()| grant)
            });
        let mut state = self.state();
        state.reserved -= 1;
        let grant = recorded?;
        state.grants.push(Grant {
            id: grant.clone(),
            name: name.clone(),
            audience,
            file,
            bytes,
            expires: self.now() + GRANT_LIFETIME,
            by: approver.to_owned(),
        });
        Ok(Handed { grant, name, bytes })
    }

    /// The files waiting for `audience`, oldest first.
    pub fn handed(&self, audience: Audience) -> Vec<Handed> {
        self.expire_grants();
        self.state()
            .grants
            .iter()
            .filter(|grant| grant.audience == audience)
            .map(|grant| Handed {
                grant: grant.id.clone(),
                name: grant.name.clone(),
                bytes: grant.bytes,
            })
            .collect()
    }

    /// Takes the file under `grant` for `who`, of `audience`, once. An unknown, taken or expired grant is refused,
    /// as is one handed for another audience, and anything that isn't a grant, a path above all.
    pub fn take_grant(
        &self,
        grant: &str,
        audience: Audience,
        who: &str,
    ) -> Result<TakenFile, String> {
        self.expire_grants();
        let found = {
            let mut state = self.state();
            let at = state
                .grants
                .iter()
                .position(|kept| kept.id == grant && kept.audience == audience);
            match at {
                Some(at) => Ok(state.grants.remove(at)),
                None => Err(match state.closed.iter().find(|(id, _)| id == grant) {
                    Some((_, "taken")) => "that file was taken already".to_owned(),
                    Some((_, "expired")) => {
                        "that file waited ten minutes and was dropped".to_owned()
                    }
                    Some((_, "revoked")) => "the user took it back before Kith read it".to_owned(),
                    _ if is_id(grant) => "no file is handed under that grant".to_owned(),
                    _ => "Kith reads only files you pick in the launcher, by their grant, never a path"
                        .to_owned(),
                }),
            }
        };
        let kept = match found {
            Ok(kept) => kept,
            Err(why) => {
                self.record("refused", "", who, &format!("take: {why}"));
                return Err(why);
            }
        };
        if let Err(why) = self.must_record("taken", &kept.id, who, &kept.name) {
            // Not recorded, so not given: it waits again.
            self.state().grants.push(kept);
            return Err(why);
        }
        {
            let mut state = self.state();
            close(&mut state, &kept.id, "taken");
            if audience == Audience::Kith {
                state.taking.push(Taking {
                    id: kept.id.clone(),
                    by: kept.by.clone(),
                    revoked_by: None,
                });
            }
        }
        Ok(TakenFile(kept))
    }

    /// Says a taken file reached its taker: it is Kith's now, and can't be taken back.
    pub fn delivered(&self, taken: TakenFile) {
        self.state().taking.retain(|taking| taking.id != taken.0.id);
    }

    /// Puts back a file that was taken but couldn't be delivered to `who`, recording why, so it can be taken again
    /// while its ten minutes last; unless the user took it back meanwhile, in which case it is dropped and recorded
    /// as `revoked`, or as many files wait as may, or are being handed, in which case it is dropped too.
    pub fn give_back(&self, taken: TakenFile, who: &str, why: &str) {
        let TakenFile(grant) = taken;
        let id = grant.id.clone();
        let revoked_by = {
            let mut state = self.state();
            let revoked_by = state
                .taking
                .iter()
                .position(|taking| taking.id == id)
                .and_then(|at| state.taking.remove(at).revoked_by);
            if revoked_by.is_some() {
                state
                    .closed
                    .retain(|(closed, how)| !(closed == &id && *how == "taken"));
                close(&mut state, &id, "revoked");
            }
            revoked_by
        };
        if let Some(approver) = revoked_by {
            self.record(
                "revoked",
                &id,
                &approver,
                &format!(
                    "{}, taken back while Kith took it, which failed: {why}",
                    grant.name
                ),
            );
            return;
        }
        let put_back = {
            let mut state = self.state();
            if state.grants.len() + state.reserved >= GRANTS_MAX {
                false
            } else {
                state
                    .closed
                    .retain(|(closed, how)| !(closed == &grant.id && *how == "taken"));
                state.grants.push(grant);
                true
            }
        };
        let detail = if put_back {
            format!("taken, not delivered: {why}; it waits again")
        } else {
            format!("taken, not delivered: {why}; dropped, as {GRANTS_MAX} files wait already")
        };
        self.record("undelivered", &id, who, &detail);
    }

    /// Takes back the file `approver` handed for Kith under `grant`, before Kith takes it, for the shell's UI
    /// `approver`: its name, recorded as `revoked`. One Kith took, one whose ten minutes passed, one taken back
    /// already, one handed for the answer or by another program, or none at all is refused, saying which. One Kith is
    /// taking right now is refused too, but marked: if it then fails to reach Kith it is dropped, not given again.
    /// The caller has checked that `approver` is the UI.
    pub fn revoke(&self, grant: &str, approver: &str) -> Result<String, String> {
        self.expire_grants();
        let found = {
            let mut state = self.state();
            let at = state.grants.iter().position(|kept| {
                kept.id == grant && kept.audience == Audience::Kith && kept.by == approver
            });
            let taking = state
                .taking
                .iter_mut()
                .find(|taking| taking.id == grant && taking.by == approver);
            match (at, taking) {
                (Some(at), _) => {
                    let kept = state.grants.remove(at);
                    close(&mut state, &kept.id, "revoked");
                    Ok(kept)
                }
                (None, Some(taking)) => {
                    taking.revoked_by.get_or_insert_with(|| approver.to_owned());
                    Err(
                        "Kith is taking it right now; if it doesn't reach Kith, it won't be given again"
                            .to_owned(),
                    )
                }
                (None, None) => Err(match state.closed.iter().find(|(id, _)| id == grant) {
                    Some((_, "taken")) => "Kith has taken it already".to_owned(),
                    Some((_, "expired")) => {
                        "it waited ten minutes and was dropped already".to_owned()
                    }
                    Some((_, "revoked")) => "you took it back already".to_owned(),
                    _ => "no file is given to Kith under that grant".to_owned(),
                }),
            }
        };
        match found {
            Ok(kept) => {
                self.record("revoked", &kept.id, approver, &kept.name);
                Ok(kept.name)
            }
            Err(why) => {
                self.record("refused", "", approver, &format!("revoke: {why}"));
                Err(why)
            }
        }
    }

    /// Drops the handed files whose ten minutes are up, recording each, so none is kept open past its time.
    fn expire_grants(&self) {
        let now = self.now();
        let expired: Vec<Grant> = {
            let mut state = self.state();
            let (expired, kept): (Vec<Grant>, Vec<Grant>) = std::mem::take(&mut state.grants)
                .into_iter()
                .partition(|grant| grant.expires <= now);
            state.grants = kept;
            for grant in &expired {
                close(&mut state, &grant.id, "expired");
            }
            expired
        };
        for grant in expired {
            self.record("expired", &grant.id, &grant.by, &grant.name);
        }
    }

    /// The conversation entry that shows proposal `id`, while it waits.
    #[cfg(test)]
    pub fn entry_of(&self, id: &str) -> Option<u64> {
        self.state()
            .pending
            .iter()
            .find(|pending| pending.id == id && pending.entry != 0)
            .map(|pending| pending.entry)
    }

    /// How many proposals are waiting.
    #[cfg(test)]
    pub fn waiting(&self) -> usize {
        self.state().pending.len()
    }

    /// Keeps a record and writes it to the ledger, as well as it can: what it records happens either way.
    pub fn record(&self, event: &'static str, id: &str, who: &str, detail: &str) {
        let _ = self.must_record(event, id, who, detail);
    }

    /// Keeps a record and writes it to the ledger, or says why it couldn't be written there, so that what it records
    /// doesn't happen. Refusals from one source are folded into one ledger entry a second, so a flood of them can't
    /// use up journald's rate limit and crowd out the approvals.
    pub fn must_record(
        &self,
        event: &'static str,
        id: &str,
        who: &str,
        detail: &str,
    ) -> Result<(), String> {
        let now = self.now();
        let (folded, write) = {
            let mut state = self.state();
            let folded = fold_due(&mut state, now);
            let write = if event == "refused" {
                match state.folded.get_mut(who) {
                    Some(fold) if now < fold.since + FOLD => {
                        fold.count += 1;
                        id.clone_into(&mut fold.id);
                        detail.clone_into(&mut fold.reason);
                        false
                    }
                    _ => {
                        state.folded.insert(
                            who.to_owned(),
                            Folded {
                                since: now,
                                count: 0,
                                id: String::new(),
                                reason: String::new(),
                            },
                        );
                        true
                    }
                }
            } else {
                true
            };
            (folded, write)
        };
        self.write_folded(folded);
        let sent = if write {
            self.ledger().write(event, id, who, detail)
        } else {
            Ok(())
        };
        // Kept only once the ledger has it: an approval that couldn't be recorded didn't happen.
        if sent.is_ok() {
            let mut state = self.state();
            if state.records.len() == RECORDS_KEPT {
                state.records.pop_front();
            }
            state.records.push_back(Record {
                event,
                id: id.to_owned(),
                who: who.to_owned(),
                detail: detail.to_owned(),
            });
        }
        sent
    }

    /// Writes the folded refusals whose second is up, or, `at_exit`, all of them.
    pub fn write_folds(&self, at_exit: bool) {
        let folded = {
            let mut state = self.state();
            if at_exit {
                let mut all: Vec<(String, Folded)> = state.folded.drain().collect();
                all.retain(|(_, fold)| fold.count > 0);
                all
            } else {
                fold_due(&mut state, self.now())
            }
        };
        self.write_folded(folded);
    }

    /// Writes due folds every second while `gate` lives, so a count held back after a flood isn't left waiting
    /// for the Gate's next event; and drops the handed files whose time is up, so none stays open longer.
    pub fn keep_writing_folds(gate: &std::sync::Arc<Self>) {
        let gate = std::sync::Arc::downgrade(gate);
        let spawned = std::thread::Builder::new()
            .name("ledger-folds".to_owned())
            .spawn(move || {
                while let Some(gate) = gate.upgrade() {
                    gate.write_folds(false);
                    gate.expire_grants();
                    drop(gate);
                    std::thread::sleep(FOLD);
                }
            });
        if let Err(err) = spawned {
            eprintln!("ai: the Ledger's fold timer: {err}");
        }
    }

    fn ledger(&self) -> crate::ledger::Ledger {
        self.ledger
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Writes folded refusals: one entry for each source, with how many more there were.
    fn write_folded(&self, folded: Vec<(String, Folded)>) {
        let ledger = self.ledger();
        for (source, fold) in folded {
            let mut fields = crate::ledger::fields("refused", &fold.id, &source, &fold.reason);
            fields[0].1 = format!("Kith's Gate: refused {} more ({source})", fold.count);
            fields.push(("REFUSED_COUNT", fold.count.to_string()));
            let _ = ledger.send(&fields);
        }
    }

    /// Sends the records to `ledger` from now on.
    #[cfg(test)]
    pub fn send_ledger_to(&self, ledger: crate::ledger::Ledger) {
        *self.ledger.write().unwrap() = ledger;
    }

    /// The records kept, oldest first.
    #[cfg(test)]
    pub fn records(&self) -> Vec<Record> {
        self.state().records.iter().cloned().collect()
    }
}

/// The folded refusals whose second is up, taken out to be written.
fn fold_due(state: &mut State, now: Instant) -> Vec<(String, Folded)> {
    let due: Vec<String> = state
        .folded
        .iter()
        .filter(|(_, fold)| now >= fold.since + FOLD)
        .map(|(source, _)| source.clone())
        .collect();
    due.into_iter()
        .filter_map(|source| {
            let fold = state.folded.remove(&source)?;
            (fold.count > 0).then_some((source, fold))
        })
        .collect()
}

fn close(state: &mut State, id: &str, why: &'static str) {
    if state.closed.len() == CLOSED_KEPT {
        state.closed.pop_front();
    }
    state.closed.push_back((id.to_owned(), why));
}

/// The catalog's actions: the three that only a suggestion offers aren't.
pub fn in_catalog(action: &Action) -> bool {
    !matches!(
        action,
        Action::QuitApp { .. } | Action::OpenFile { .. } | Action::OpenSettings { .. }
    )
}

/// Whether `text` looks like one of [`random_id`]'s ids.
pub fn is_id(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// A file the UI handed, checked and opened again read-only for the Gate's own reads: a regular file, open for
/// reading, not a bare path. Kith never gets this descriptor: see [`autark_common::pick::sealed_copy`].
fn read_only(fd: std::os::fd::OwnedFd) -> Result<std::fs::File, String> {
    use rustix::fs::{FileType, OFlags};
    let flags = rustix::fs::fcntl_getfl(&fd).map_err(|err| err.to_string())?;
    if flags.contains(OFlags::PATH) {
        return Err("a path-only descriptor isn't an open file".to_owned());
    }
    if flags & (OFlags::WRONLY | OFlags::RDWR) == OFlags::WRONLY {
        return Err("it isn't open for reading".to_owned());
    }
    let stat = rustix::fs::fstat(&fd).map_err(|err| err.to_string())?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err("it isn't a file".to_owned());
    }
    // A fresh description through the descriptor itself, read-only: its own offset, and no write.
    let again = rustix::fs::open(
        format!("/proc/self/fd/{}", std::os::fd::AsRawFd::as_raw_fd(&fd)),
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOCTTY,
        rustix::fs::Mode::empty(),
    )
    .map_err(|err| err.to_string())?;
    let same = rustix::fs::fstat(&again).map_err(|err| err.to_string())?;
    if (same.st_dev, same.st_ino) != (stat.st_dev, stat.st_ino) {
        return Err("it changed as it was opened again".to_owned());
    }
    Ok(std::fs::File::from(again))
}

/// 128 random bits, as hex.
pub fn random_id() -> std::io::Result<String> {
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Text from a caller, made safe to show: control characters and the line and paragraph separators (U+2028,
/// U+2029) become spaces, and format characters (Unicode's
/// `Cf`: bidirectional overrides such as U+202E, zero-width spaces and joiners, the BOM) are dropped, so what
/// shows is what is there. At most `max` characters.
pub fn clean(text: &str, max: usize) -> String {
    text.chars()
        .filter(|c| !is_format(*c))
        .map(|c| {
            if c.is_control() || c == '\u{2028}' || c == '\u{2029}' {
                ' '
            } else {
                c
            }
        })
        .take(max)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Whether `c` is a format character, Unicode's general category `Cf` (Unicode 16).
fn is_format(c: char) -> bool {
    matches!(u32::from(c),
        0x00AD
        | 0x0600..=0x0605
        | 0x061C
        | 0x06DD
        | 0x070F
        | 0x0890..=0x0891
        | 0x08E2
        | 0x180E
        | 0x200B..=0x200F
        | 0x202A..=0x202E
        | 0x2060..=0x2064
        | 0x2066..=0x206F
        | 0xFEFF
        | 0xFFF9..=0xFFFB
        | 0x110BD
        | 0x110CD
        | 0x13430..=0x1343F
        | 0x1BCA0..=0x1BCA3
        | 0x1D173..=0x1D17A
        | 0xE0001
        | 0xE0020..=0xE007F)
}

/// A card's lines for `offer`, drawn by the Gate from its typed content.
pub fn offer_card(offer: &Offer) -> Vec<String> {
    match offer {
        Offer::Actions(actions) => actions.iter().map(card).collect(),
        Offer::Remember(text) => vec![format!("Remember “{}”", clean(text, FACT_MAX))],
        Offer::Task(task) => task_card(task),
    }
}

/// What a task will do, line by line: its name and when, what each run does, and every file it reads, page it
/// fetches and skill it runs, so nothing it reaches is left off the card.
pub fn task_card(task: &crate::tasks::Task) -> Vec<String> {
    let when = &task.when;
    let at = clean(&when.time, 5);
    let schedule = match when.every.as_str() {
        "once" => format!("once, on {} at {at}", clean(&when.date, 10)),
        "month" => format!("on day {} of each month at {at}", when.day),
        "day" => format!("every day at {at}"),
        every => format!("every {} at {at}", clean(every, 12)),
    };
    let mut lines = vec![format!(
        "Create the task “{}”, {schedule}",
        clean(&task.name, 60)
    )];
    if task.remind {
        lines.push(format!("Remind you: “{}”", clean(&task.prompt, 300)));
    } else {
        lines.push(format!("Each run: {}", clean(&task.prompt, 300)));
    }
    lines.extend(
        task.reads
            .iter()
            .map(|path| format!("Reads {}", clean(path, 200))),
    );
    lines.extend(
        task.urls
            .iter()
            .map(|url| format!("Fetches {}", clean(url, 200))),
    );
    if !task.skill.is_empty() {
        lines.push(format!("Runs the skill “{}”", clean(&task.skill, 60)));
    }
    lines
}

/// One line of a card, drawn from the typed action: what will happen, never the proposer's words.
pub fn card(action: &Action) -> String {
    let state = |on: bool| if on { "on" } else { "off" };
    match action {
        Action::SetVolume { percent } => format!("Set the volume to {}%", (*percent).min(100)),
        Action::Mute { on: true } => "Mute the sound".to_owned(),
        Action::Mute { on: false } => "Unmute the sound".to_owned(),
        Action::SetBrightness { percent } => format!(
            "Set the display brightness to {}%",
            (*percent).clamp(5, 100)
        ),
        Action::Wifi { on } => format!("Turn Wi-Fi {}", state(*on)),
        Action::Focus { on } => format!("Turn Focus {}", state(*on)),
        Action::NightLight { on } => format!("Turn night light {}", state(*on)),
        Action::Lock => "Lock the screen".to_owned(),
        Action::Sleep => "Put the laptop to sleep".to_owned(),
        Action::OpenApp { name } => format!("Open the app “{}”", clean(name, 80)),
        Action::OpenUrl { url } => format!("Open {} in the browser", clean(url, 200)),
        Action::QuitApp { app } => format!("Quit the app in {}", clean(app, 200)),
        Action::OpenFile { path } => format!("Open the file {}", clean(path, 200)),
        Action::OpenSettings { pane } => format!("Open Settings at “{}”", clean(pane, 40)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uid() -> u32 {
        // SAFETY: geteuid has no preconditions.
        unsafe { libc::geteuid() }
    }

    fn file(path: &str) -> (u64, u64) {
        crate::peer::identity(&std::fs::metadata(path).unwrap())
    }

    /// A real UI program when it is installed here, else a root-owned stand-in.
    fn ui_program() -> String {
        ["/usr/bin/autark-launcher", "/usr/bin/env"]
            .into_iter()
            .find(|path| std::path::Path::new(path).exists())
            .unwrap()
            .to_owned()
    }

    /// A peer that names `exe` and runs the file at `runs`.
    fn peer(exe: &str, runs: &str, cgroup: &str) -> Peer {
        Peer {
            pid: 1,
            uid: uid(),
            exe: exe.to_owned(),
            exe_file: file(runs),
            mount_ns: crate::peer::own_mount_ns().unwrap(),
            cgroup: cgroup.to_owned(),
        }
    }

    fn approvers() -> Approvers {
        Approvers {
            programs: vec![ui_program()],
            user_programs: Vec::new(),
            session_scope: false,
            cage: CAGE.to_owned(),
            uid: uid(),
            mount_ns: crate::peer::own_mount_ns().ok(),
        }
    }

    fn session() -> String {
        format!("/user.slice/user-{}.slice/session-2.scope", uid())
    }

    fn app(scope: &str) -> String {
        format!(
            "/user.slice/user-{0}.slice/user@{0}.service/app.slice/{scope}",
            uid()
        )
    }

    #[test]
    fn only_the_ui_file_outside_the_cage_and_as_you_approves() {
        let approvers = approvers();
        let ui = ui_program();
        assert_eq!(
            approvers.check(&peer(&ui, &ui, &session())),
            Ok(Trusted::Installed)
        );
        // The name is never enough: the file run must be the program's.
        let spoofed = approvers.check(&peer(&ui, "/usr/bin/true", &session()));
        assert_eq!(spoofed.unwrap_err(), format!("{ui} isn't the shell's UI"));
        let deleted = format!("{ui} (deleted)");
        assert!(
            approvers
                .check(&peer(&deleted, "/usr/bin/true", &session()))
                .is_err()
        );
        let shell = approvers.check(&peer("/usr/bin/true", "/usr/bin/true", &session()));
        assert_eq!(shell.unwrap_err(), "/usr/bin/true isn't the shell's UI");
        let caged = approvers.check(&peer(&ui, &ui, &app("app-autark-kith-1f2e.scope")));
        assert_eq!(caged.unwrap_err(), "the approver is in Kith's cage");
        let other = Peer {
            uid: uid() + 1,
            ..peer(&ui, &ui, &session())
        };
        assert!(approvers.check(&other).is_err());
        let elsewhere = Peer {
            mount_ns: (0, 0),
            ..peer(&ui, &ui, &session())
        };
        assert_eq!(
            approvers.check(&elsewhere).unwrap_err(),
            "the approver isn't in this mount namespace"
        );
    }

    #[test]
    fn a_program_you_can_write_approves_only_through_the_dev_switch() {
        let own = std::env::current_exe().unwrap().display().to_string();
        let mine = Approvers {
            programs: vec![own.clone()],
            ..approvers()
        };
        let refused = mine.check(&peer(&own, &own, &session()));
        assert!(
            refused
                .unwrap_err()
                .ends_with("isn't owned by root and closed to everyone else")
        );
        let dev = Approvers {
            user_programs: vec![own.clone()],
            ..approvers()
        };
        assert_eq!(
            dev.check(&peer(&own, &own, &session())),
            Ok(Trusted::Development)
        );
        // Off by default: ~/.local/bin isn't trusted.
        assert!(Approvers::shell(false).user_programs.is_empty());
        assert!(Approvers::shell(true).user_programs.iter().all(|path| {
            path.ends_with(&format!("/.local/bin/{}", path.rsplit('/').next().unwrap()))
        }));
    }

    #[test]
    fn the_real_ui_outside_the_login_session_is_refused() {
        let approvers = Approvers {
            session_scope: true,
            ..approvers()
        };
        let ui = ui_program();
        for cgroup in [
            app("app-autark-terminal-1a2b.scope"),
            app("app-org.example.Editor-77.scope"),
            format!(
                "/user.slice/user-{0}.slice/user@{0}.service/session.slice/autark-launcher.service",
                uid()
            ),
        ] {
            let refused = approvers.check(&peer(&ui, &ui, &cgroup));
            assert_eq!(
                refused.unwrap_err(),
                format!("the approver isn't in your login session's scope but in {cgroup}")
            );
        }
        // A login session's own scope, when this machine has one.
        let slice = format!("/sys/fs/cgroup/user.slice/user-{}.slice", uid());
        let scope = std::fs::read_dir(&slice)
            .into_iter()
            .flatten()
            .flatten()
            .find_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                (name.starts_with("session-") && name.ends_with(".scope")).then_some(name)
            });
        if let Some(scope) = scope {
            let cgroup = format!("/user.slice/user-{}.slice/{scope}", uid());
            assert_eq!(
                approvers.check(&peer(&ui, &ui, &cgroup)),
                Ok(Trusted::Installed)
            );
        }
    }

    #[test]
    fn the_session_scope_is_a_root_owned_login_scope() {
        assert!(!in_session_scope(
            "/user.slice/user-1000.slice/user@1000.service/session.slice/x.service",
            1000
        ));
        assert!(!in_session_scope(
            "/user.slice/user-1000.slice/session-../../x.scope",
            1000
        ));
        assert!(!in_session_scope(
            "/user.slice/user-1001.slice/session-2.scope",
            1000
        ));
        // The real one, when the tests run in a login session.
        let own = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
        let own = own.trim().strip_prefix("0::").unwrap_or_default();
        if own.contains("/session-") && !own.contains("user@") {
            // SAFETY: geteuid has no preconditions.
            assert!(in_session_scope(own, unsafe { libc::geteuid() }));
        }
    }

    #[test]
    fn cards_say_what_will_happen_from_the_typed_action() {
        assert_eq!(card(&Action::Wifi { on: false }), "Turn Wi-Fi off");
        assert_eq!(
            card(&Action::SetVolume { percent: 130 }),
            "Set the volume to 100%"
        );
        assert_eq!(
            card(&Action::OpenApp {
                name: "Files\n\nApproved by you".to_owned()
            }),
            "Open the app “Files  Approved by you”"
        );
        // A right-to-left override or a zero-width space can't make the card say something else.
        assert_eq!(
            card(&Action::OpenUrl {
                url: "https://evil.example/\u{202E}moc.knab\u{200B}".to_owned()
            }),
            "Open https://evil.example/moc.knab in the browser"
        );
        assert_eq!(clean("a\u{FEFF}b\u{2066}c\u{E0041}", 10), "abc");
        // A line or paragraph separator can't start a second line that looks like the card's own.
        assert_eq!(
            card(&Action::OpenApp {
                name: "Files\u{2028}Approved by you\u{2029}".to_owned()
            }),
            "Open the app “Files Approved by you”"
        );
    }

    #[test]
    fn a_proposal_runs_once_and_only_as_stored() {
        let gate = Gate::new(approvers());
        let proposed = gate
            .propose(
                "/kith",
                Offer::Actions(vec![Action::Mute { on: true }, Action::Lock]),
                "because",
            )
            .unwrap();
        assert_eq!(proposed.id.len(), 32);
        assert_eq!(proposed.card, ["Mute the sound", "Lock the screen"]);
        assert!(gate.take(&proposed.id, Some(&[2]), None, "ui").is_err());
        let taken = gate.take(&proposed.id, Some(&[1, 1]), None, "ui").unwrap();
        assert_eq!(taken.chosen, [1]);
        assert_eq!(
            taken.offer,
            Offer::Actions(vec![Action::Mute { on: true }, Action::Lock])
        );
        assert_eq!(
            gate.take(&proposed.id, None, None, "ui").unwrap_err(),
            "that proposal has been approved already"
        );
    }

    #[test]
    fn the_suggestion_only_actions_cannot_be_proposed() {
        let gate = Gate::new(approvers());
        let quit = Action::QuitApp {
            app: "/user.slice/x".to_owned(),
        };
        assert!(
            gate.propose("/kith", Offer::Actions(vec![quit]), "")
                .is_err()
        );
        assert!(
            gate.propose("/kith", Offer::Actions(Vec::new()), "")
                .is_err()
        );
        assert!(
            gate.propose("/kith", Offer::Remember(" \u{200B} ".to_owned()), "")
                .is_err()
        );
        assert_eq!(gate.records().last().unwrap().event, "refused");
    }
}
