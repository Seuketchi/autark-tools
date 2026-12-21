//! The daemon's brain: which scopes are admitted, what each may do, who is being asked, and the nft script that
//! follows from it. Everything it does to the machine goes through [`Host`], so the tests run it on a fake.

use std::collections::{BTreeMap, BTreeSet};

use autark_common::launch::parse_scope_name;

use crate::cgroup::{ScopeLocation, locate, unified_path};
use crate::nflog::Destination;
use crate::policy::{ASKED_FILE, Policy, PolicySet, valid_app, with_answer};
use crate::render::{self, Desired, STATIC_RULESET, Verdict};

/// The programs that may call `Admit` (`/proc/<caller>/exe` must be one of these). They are the ones that start apps
/// through `autark_common::launch`. A program that was upgraded while it runs reads `<path> (deleted)`, and that is
/// still the program that was installed there (see [`is_allowed_caller`]).
pub const ALLOWED_CALLERS: &[&str] = &[
    "/usr/bin/autark-launch",
    "/usr/bin/autark-launcher",
    "/usr/bin/autark-dock",
    "/usr/bin/autark-notifyd",
];

/// Whether `/proc/<pid>/exe` of a caller says one of [`ALLOWED_CALLERS`], or that one with ` (deleted)` after it.
pub fn is_allowed_caller(exe: &str) -> bool {
    let path = exe.strip_suffix(" (deleted)").unwrap_or(exe);
    ALLOWED_CALLERS.contains(&path)
}

/// How long after a question was asked or dismissed the same app is not asked about again, in seconds.
pub const ASK_COOLDOWN: u64 = 60;

/// How long a notice may stay unanswered before it counts as dismissed, in seconds. A notification server that died
/// would otherwise leave the app unasked for good.
pub const NOTICE_TTL: u64 = 120;

/// A notice that was shown, as its notification server numbers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct NoticeId(pub u64);

/// What happened to a notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeEvent {
    Answered {
        id: NoticeId,
        policy: Policy,
    },
    /// Closed without an answer: dismissed, timed out or closed by the server.
    Dismissed {
        id: NoticeId,
    },
}

/// Who is calling `Admit`, as the bus knows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caller {
    pub uid: u32,
    pub pid: u32,
}

/// Why a scope was not admitted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmitError {
    /// The call is not allowed: the caller, the scope or the process is not what it has to be.
    Denied(String),
    /// The call was fine and the kernel refused the rules.
    Nft(String),
}

impl std::fmt::Display for AdmitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Denied(why) => write!(f, "denied: {why}"),
            Self::Nft(why) => write!(f, "nft: {why}"),
        }
    }
}

/// Why [`Engine::set_policy`] changed nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetError {
    /// The app is not a desktop id.
    Invalid(String),
    /// Another file (`10-owner.toml`, any file after `00-asked.toml`) has a line for the app, which would win.
    Overridden(String),
    /// The answers could not be saved, or the rules loaded.
    Failed(String),
}

impl std::fmt::Display for SetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(why) | Self::Overridden(why) | Self::Failed(why) => f.write_str(why),
        }
    }
}

/// The machine, as far as the engine touches it.
pub trait Host {
    /// Loads a script into nft, all or nothing.
    fn nft(&mut self, script: &str) -> Result<(), String>;
    /// `/proc/<pid>/cgroup`.
    fn proc_cgroup(&self, pid: u32) -> Result<String, String>;
    /// Where `/proc/<pid>/exe` points.
    fn proc_exe(&self, pid: u32) -> Result<String, String>;
    /// The user that owns the process.
    fn proc_uid(&self, pid: u32) -> Result<u32, String>;
    /// The id of the cgroup at this path (relative to the cgroup mount), if it exists.
    fn cgroup_id(&self, path: &str) -> Option<u64>;
    /// The names of the cgroups inside this one.
    fn cgroup_children(&self, path: &str) -> Vec<String>;
    /// The paths of the `app.slice` cgroups that exist.
    fn app_slices(&self) -> Vec<String>;
    /// `/etc/autark/net.d/*`, as `(file name, text)`, in name order.
    fn policy_files(&self) -> Vec<(String, String)>;
    /// Replaces [`crate::policy::ASKED_FILE`].
    fn save_answers(&mut self, text: &str) -> Result<(), String>;
    /// What the last run saved with [`Host::save_state`].
    fn load_state(&self) -> Option<String>;
    /// Keeps the admitted scopes for a restart of the daemon.
    fn save_state(&mut self, text: &str) -> Result<(), String>;
    /// Shows the notice to the user `uid`.
    fn notify(
        &mut self,
        uid: u32,
        app: &str,
        dest: Option<Destination>,
    ) -> Result<NoticeId, String>;
    fn close_notice(&mut self, id: NoticeId);
    /// Seconds, from a clock that does not go back.
    fn now(&self) -> u64;
    fn log(&self, line: &str);
}

/// A scope the kernel has a verdict for.
#[derive(Debug, Clone)]
struct Admitted {
    id: u64,
    name: String,
    /// The cgroup path, relative to the cgroup mount.
    path: String,
    uid: u32,
    /// The app (`firefox`); `None` for a scope that is not Autark's (see [`PolicySet::foreign_allowed`]).
    app: Option<String>,
    /// The tag of its ask chain, once it needed one.
    tag: Option<u32>,
}

/// An app that has been asked about.
#[derive(Debug, Default)]
struct Ask {
    /// The notice on screen and when it was shown.
    notice: Option<(NoticeId, u64)>,
    /// When the app was last asked about or the notice dismissed.
    last: Option<u64>,
}

/// The engine.
pub struct Engine<H: Host> {
    host: H,
    files: Vec<(String, String)>,
    loaded: bool,
    policies: PolicySet,
    /// By cgroup path.
    scopes: BTreeMap<String, Admitted>,
    /// The `app.slice` cgroups that are looked at: path to id.
    slices: BTreeMap<String, u64>,
    /// The ask chains that the kernel has now.
    kernel_tags: BTreeSet<u32>,
    next_tag: u32,
    asks: BTreeMap<String, Ask>,
    /// The kernel does not match what is wanted yet.
    dirty: bool,
    saved_state: Option<String>,
}

impl<H: Host> Engine<H> {
    pub fn new(host: H) -> Self {
        Self {
            host,
            files: Vec::new(),
            loaded: false,
            policies: PolicySet::default(),
            scopes: BTreeMap::new(),
            slices: BTreeMap::new(),
            kernel_tags: BTreeSet::new(),
            next_tag: 1,
            asks: BTreeMap::new(),
            dirty: false,
            saved_state: None,
        }
    }

    pub fn host(&self) -> &H {
        &self.host
    }

    pub fn host_mut(&mut self) -> &mut H {
        &mut self.host
    }

    /// Reads the policies and the state of the last run, and loads the whole ruleset in one transaction.
    ///
    /// The table is made from scratch, so the scopes that the last run admitted and that still exist (same path, same
    /// cgroup id) are put back in the same transaction: an app that is running keeps its network across a restart of
    /// the daemon, and nothing in between sees an empty map.
    pub fn start(&mut self) -> Result<(), String> {
        self.reload_policies();
        self.restore();
        self.discover_slices();
        self.discover_foreign();
        self.assign_tags();
        // The ask chains the last run left in the kernel are deleted in the same transaction.
        let script = format!(
            "{STATIC_RULESET}\n{}",
            render::script(&self.desired(), &self.kernel_tags)
        );
        self.host.nft(&script)?;
        self.kernel_tags = self.wanted_tags();
        self.dirty = false;
        self.persist();
        Ok(())
    }

    /// `Admit(scope, pid)`: installs the rules for the scope that holds `pid`, after checking the call.
    ///
    /// Nothing in the arguments is believed. The caller has to be one of Autark's programs (by the executable the bus
    /// says it runs), the scope has to be spelled the way `launch` spells it, and the process has to be in exactly that
    /// scope, in the `app.slice` of the caller's own user, and be that user's. The name of the scope only chooses the
    /// policy after all that.
    pub fn admit(&mut self, caller: Caller, scope: &str, pid: u32) -> Result<(), AdmitError> {
        let result = self.admit_checked(caller, scope, pid);
        if matches!(result, Err(AdmitError::Denied(_))) {
            self.watch_slice_of(caller, pid);
        }
        result
    }

    /// The launcher runs the app whatever `Admit` answers, so a refusal must not leave the app's `app.slice` unwatched
    /// until the next sweep: if the process is in a scope of the caller's own `app.slice`, that slice is watched now
    /// (and the scope falls to the catch-all). Watching a real `app.slice` only holds more back, so this needs no
    /// trust in the caller.
    fn watch_slice_of(&mut self, caller: Caller, pid: u32) {
        let Ok(located) = self.locate(pid) else {
            return;
        };
        if located.uid != caller.uid {
            return;
        }
        let Some(id) = self.host.cgroup_id(&located.app_slice) else {
            return;
        };
        if self.slices.get(&located.app_slice) == Some(&id) {
            return;
        }
        self.slices.insert(located.app_slice, id);
        if let Err(err) = self.sync() {
            self.dirty = true;
            self.host.log(&format!("cannot watch the app.slice: {err}"));
        }
    }

    fn admit_checked(&mut self, caller: Caller, scope: &str, pid: u32) -> Result<(), AdmitError> {
        let deny = |why: &str| Err(AdmitError::Denied(why.to_string()));
        let exe = self
            .host
            .proc_exe(caller.pid)
            .map_err(|err| AdmitError::Denied(format!("caller: {err}")))?;
        if !is_allowed_caller(&exe) {
            return deny("the caller is not one of Autark's programs");
        }
        let Some(name) = parse_scope_name(scope) else {
            return deny("the scope is not named the way launch names it");
        };
        let located = self.locate(pid)?;
        if located.scope != scope {
            return deny("the process is not in that scope");
        }
        if located.uid != caller.uid {
            return deny("the scope is not the caller's");
        }
        match self.host.proc_uid(pid) {
            Ok(uid) if uid == caller.uid => {}
            Ok(_) => return deny("the process is not the caller's"),
            Err(err) => return deny(&format!("process: {err}")),
        }
        let (Some(scope_id), Some(slice_id)) = (
            self.host.cgroup_id(&located.path),
            self.host.cgroup_id(&located.app_slice),
        ) else {
            return deny("the scope has no cgroup");
        };
        // The process could have been moved while it was looked at.
        if self.locate(pid)?.path != located.path {
            return deny("the process moved");
        }
        if self
            .scopes
            .get(&located.path)
            .is_some_and(|known| known.id == scope_id)
        {
            return Ok(());
        }

        let previous_slice = self.slices.insert(located.app_slice.clone(), slice_id);
        let previous = self.scopes.insert(
            located.path.clone(),
            Admitted {
                id: scope_id,
                name: scope.to_string(),
                path: located.path.clone(),
                uid: caller.uid,
                app: Some(name.app),
                tag: None,
            },
        );
        self.assign_tags();
        if let Err(err) = self.sync() {
            // Not admitted: the scope stays under the catch-all, and the caller is told.
            match previous {
                Some(old) => self.scopes.insert(located.path, old),
                None => self.scopes.remove(&located.path),
            };
            if previous_slice.is_none() {
                self.slices.remove(&located.app_slice);
            }
            self.dirty = true;
            return Err(AdmitError::Nft(err));
        }
        Ok(())
    }

    /// A packet from an ask chain was logged.
    pub fn ask_packet(&mut self, tag: u32, dest: Option<Destination>) {
        let Some(scope) = self.scopes.values().find(|scope| scope.tag == Some(tag)) else {
            return;
        };
        let Some(app) = scope.app.clone() else { return };
        if self.policies.get(&app).is_some() {
            // Answered a moment ago; the packet was logged before the rules changed.
            return;
        }
        let uid = scope.uid;
        let now = self.host.now();
        let ask = self.asks.entry(app.clone()).or_default();
        if ask.notice.is_some()
            || ask
                .last
                .is_some_and(|last| now.saturating_sub(last) < ASK_COOLDOWN)
        {
            return;
        }
        match self.host.notify(uid, &app, dest) {
            Ok(id) => {
                ask.notice = Some((id, now));
                ask.last = Some(now);
            }
            Err(err) => {
                ask.last = Some(now);
                self.host.log(&format!("cannot ask about {app}: {err}"));
            }
        }
    }

    /// The user answered a notice or closed it.
    pub fn notice_event(&mut self, event: NoticeEvent) {
        let id = match event {
            NoticeEvent::Answered { id, .. } | NoticeEvent::Dismissed { id } => id,
        };
        let Some(app) = self
            .asks
            .iter()
            .find(|(_, ask)| ask.notice.is_some_and(|(shown, _)| shown == id))
            .map(|(app, _)| app.clone())
        else {
            return;
        };
        let now = self.host.now();
        let ask = self.asks.get_mut(&app).expect("just found");
        ask.notice = None;
        ask.last = Some(now);
        let NoticeEvent::Answered { policy, .. } = event else {
            // A dismissal is not an answer: nothing is saved and the rules stay as they are.
            return;
        };
        // The file as it is now, not as the last tick saw it: an answer must not overwrite someone else's change.
        let files = self.host.policy_files();
        let existing = files
            .iter()
            .find(|(name, _)| name == ASKED_FILE)
            .map(|(_, text)| text.as_str())
            .unwrap_or("");
        let saved =
            with_answer(existing, &app, policy).and_then(|text| self.host.save_answers(&text));
        if let Err(err) = saved {
            self.host
                .log(&format!("cannot save the answer for {app}: {err}"));
            return;
        }
        self.asks.remove(&app);
        self.reload_policies();
        self.assign_tags();
        if let Err(err) = self.sync() {
            self.host.log(&format!("cannot load the rules: {err}"));
        }
    }

    /// The owner's answer for `app`, given in Settings (the caller has been authorised by now): saved in
    /// [`ASKED_FILE`] like the answer to a notice, and applied to every scope of the app that runs, and to the next ones.
    ///
    /// A line for the app in a file that sorts after `00-asked.toml` would win over this answer, so then nothing is
    /// saved and the error says so: an answer that does nothing is not given.
    pub fn set_policy(&mut self, app: &str, policy: Policy) -> Result<(), SetError> {
        if !valid_app(app) {
            return Err(SetError::Invalid(format!("{app:?} is not an app id")));
        }
        // The files as they are now, not as the last tick saw them.
        let files = self.host.policy_files();
        let existing = files
            .iter()
            .find(|(name, _)| name == ASKED_FILE)
            .map(|(_, text)| text.as_str())
            .unwrap_or("");
        let text = with_answer(existing, app, policy).map_err(SetError::Failed)?;
        let mut after: Vec<(String, String)> = files
            .iter()
            .filter(|(name, _)| name != ASKED_FILE)
            .cloned()
            .collect();
        after.push((ASKED_FILE.to_string(), text.clone()));
        after.sort();
        let (merged, _) = PolicySet::from_files(&after);
        if merged.get(app) != Some(policy) {
            // `files` is sorted by name (the `Host` contract), so from the back is the file that wins.
            let by = files
                .iter()
                .rev()
                .filter(|(name, _)| name != ASKED_FILE)
                .find(|file| {
                    PolicySet::from_files(std::slice::from_ref(file))
                        .0
                        .get(app)
                        .is_some()
                })
                .map_or("another file", |(name, _)| name.as_str());
            return Err(SetError::Overridden(format!(
                "{app} has a line in {by}, which wins over this answer: change it there"
            )));
        }
        self.host.save_answers(&text).map_err(SetError::Failed)?;
        if let Some(ask) = self.asks.remove(app)
            && let Some((id, _)) = ask.notice
        {
            self.host.close_notice(id);
        }
        self.reload_policies();
        self.assign_tags();
        self.sync().map_err(|err| {
            SetError::Failed(format!(
                "saved, but the rules could not be loaded (they are tried again): {err}"
            ))
        })
    }

    /// Housekeeping, every couple of seconds: policy files, scopes that are gone, new slices, old notices, and a retry
    /// of rules that did not load.
    pub fn tick(&mut self) {
        self.reload_policies();
        self.discover_slices();
        self.sweep();
        self.discover_foreign();
        let now = self.host.now();
        let expired: Vec<String> = self
            .asks
            .iter()
            .filter(|(_, ask)| {
                ask.notice
                    .is_some_and(|(_, shown)| now.saturating_sub(shown) >= NOTICE_TTL)
            })
            .map(|(app, _)| app.clone())
            .collect();
        for app in expired {
            if let Some(ask) = self.asks.get_mut(&app)
                && let Some((id, shown)) = ask.notice.take()
            {
                ask.last = Some(shown);
                self.host.close_notice(id);
            }
        }
        self.assign_tags();
        if self.dirty
            && let Err(err) = self.sync()
        {
            self.host.log(&format!("cannot load the rules: {err}"));
        }
    }

    /// What the kernel does with this scope, if it is admitted.
    pub fn verdict_of(&self, scope: &str) -> Option<Verdict> {
        self.scopes
            .values()
            .find(|known| known.name == scope)
            .map(|known| self.verdict(known))
    }

    fn verdict(&self, scope: &Admitted) -> Verdict {
        let Some(app) = &scope.app else {
            return Verdict::Accept;
        };
        match self.policies.get(app) {
            Some(Policy::Allow) => Verdict::Accept,
            Some(Policy::Lan) => Verdict::Lan,
            Some(Policy::Tailnet) => Verdict::Tailnet,
            Some(Policy::Block) => Verdict::Block,
            None => Verdict::Ask {
                tag: scope.tag.unwrap_or(0),
            },
        }
    }

    fn locate(&self, pid: u32) -> Result<ScopeLocation, AdmitError> {
        let denied = |why: String| AdmitError::Denied(why);
        let file = self
            .host
            .proc_cgroup(pid)
            .map_err(|err| denied(format!("process: {err}")))?;
        let path = unified_path(&file)
            .ok_or_else(|| denied("the process is in no unified cgroup".into()))?;
        locate(&path)
            .ok_or_else(|| denied("the process is not in a scope of a user's app.slice".into()))
    }

    fn desired(&self) -> Desired {
        Desired {
            slices: self.slices.values().copied().collect(),
            scopes: self
                .scopes
                .values()
                .map(|scope| (scope.id, self.verdict(scope)))
                .collect(),
        }
    }

    fn wanted_tags(&self) -> BTreeSet<u32> {
        self.scopes
            .values()
            .filter_map(|scope| match self.verdict(scope) {
                Verdict::Ask { tag } => Some(tag),
                _ => None,
            })
            .collect()
    }

    /// Gives a tag to every scope that needs an ask chain and has none.
    fn assign_tags(&mut self) {
        let policies = &self.policies;
        for scope in self.scopes.values_mut() {
            let unknown = scope
                .app
                .as_ref()
                .is_some_and(|app| policies.get(app).is_none());
            if unknown && scope.tag.is_none() {
                scope.tag = Some(self.next_tag);
                self.next_tag += 1;
            }
        }
    }

    /// Makes the kernel match what is wanted, in one transaction.
    fn sync(&mut self) -> Result<(), String> {
        let wanted = self.wanted_tags();
        let stale: BTreeSet<u32> = self.kernel_tags.difference(&wanted).copied().collect();
        self.host.nft(&render::script(&self.desired(), &stale))?;
        self.kernel_tags = wanted;
        self.dirty = false;
        self.persist();
        Ok(())
    }

    /// Keeps what a restart needs: the scopes that are Autark's.
    fn persist(&mut self) {
        // The ask chains the kernel has, so that the next run can delete them (the table is not made from scratch).
        let mut head = toml::Table::new();
        let tags = self
            .kernel_tags
            .iter()
            .map(|tag| toml::Value::Integer(i64::from(*tag)));
        head.insert("tags".into(), toml::Value::Array(tags.collect()));
        let mut text = toml::to_string(&head).unwrap_or_default();
        for scope in self.scopes.values().filter(|scope| scope.app.is_some()) {
            let mut table = toml::Table::new();
            table.insert("id".into(), toml::Value::String(scope.id.to_string()));
            table.insert("uid".into(), toml::Value::Integer(i64::from(scope.uid)));
            table.insert("name".into(), toml::Value::String(scope.name.clone()));
            table.insert("path".into(), toml::Value::String(scope.path.clone()));
            let mut doc = toml::Table::new();
            doc.insert(
                "scope".into(),
                toml::Value::Array(vec![toml::Value::Table(table)]),
            );
            text.push_str(&toml::to_string(&doc).unwrap_or_default());
        }
        if self.saved_state.as_deref() == Some(text.as_str()) {
            return;
        }
        match self.host.save_state(&text) {
            Ok(()) => self.saved_state = Some(text),
            Err(err) => self.host.log(&format!("cannot keep the state: {err}")),
        }
    }

    /// Takes back the scopes the last run admitted that are still the same cgroups.
    fn restore(&mut self) {
        let Some(text) = self.host.load_state() else {
            return;
        };
        let Ok(doc) = text.parse::<toml::Table>() else {
            self.host
                .log("the saved state does not parse; starting without it");
            return;
        };
        if let Some(tags) = doc.get("tags").and_then(toml::Value::as_array) {
            self.kernel_tags = tags
                .iter()
                .filter_map(|tag| u32::try_from(tag.as_integer()?).ok())
                .collect();
        }
        let Some(entries) = doc.get("scope").and_then(toml::Value::as_array) else {
            return;
        };
        for entry in entries {
            let field = |key: &str| entry.get(key);
            let (Some(id), Some(name), Some(path), Some(uid)) = (
                field("id")
                    .and_then(toml::Value::as_str)
                    .and_then(|id| id.parse::<u64>().ok()),
                field("name").and_then(toml::Value::as_str),
                field("path").and_then(toml::Value::as_str),
                field("uid")
                    .and_then(toml::Value::as_integer)
                    .and_then(|uid| u32::try_from(uid).ok()),
            ) else {
                continue;
            };
            let Some(parsed) = parse_scope_name(name) else {
                continue;
            };
            let Some(found) = locate(&format!("/{path}")) else {
                continue;
            };
            if found.scope != name
                || found.path != path
                || found.uid != uid
                || self.host.cgroup_id(path) != Some(id)
            {
                continue;
            }
            self.scopes.insert(
                path.to_string(),
                Admitted {
                    id,
                    name: name.to_string(),
                    path: path.to_string(),
                    uid,
                    app: Some(parsed.app),
                    tag: None,
                },
            );
        }
    }

    fn reload_policies(&mut self) {
        let files = self.host.policy_files();
        if self.loaded && files == self.files {
            return;
        }
        self.loaded = true;
        let (policies, problems) = PolicySet::from_files(&files);
        for problem in problems {
            self.host.log(&problem);
        }
        self.files = files;
        if policies != self.policies {
            self.policies = policies;
            self.dirty = true;
        }
    }

    /// Watches the `app.slice` cgroups that exist, and drops the ones that are gone.
    fn discover_slices(&mut self) {
        let mut changed = false;
        for path in self.host.app_slices() {
            // The catch-all covers everything under a watched cgroup, so only a user's `app.slice`, spelled the one way
            // systemd spells it, may be watched; the host is not trusted to list nothing else.
            if locate(&format!("/{path}/probe.scope")).is_none() {
                continue;
            }
            if let Some(id) = self.host.cgroup_id(&path) {
                changed |= self.slices.insert(path, id) != Some(id);
            }
        }
        let gone: Vec<String> = self
            .slices
            .iter()
            .filter(|(path, id)| self.host.cgroup_id(path) != Some(**id))
            .map(|(path, _)| path.clone())
            .collect();
        for path in gone {
            self.slices.remove(&path);
            changed = true;
        }
        self.dirty |= changed;
    }

    /// Drops the scopes whose cgroup is gone or is another cgroup now.
    fn sweep(&mut self) {
        let gone: Vec<String> = self
            .scopes
            .values()
            .filter(|scope| self.host.cgroup_id(&scope.path) != Some(scope.id))
            .map(|scope| scope.path.clone())
            .collect();
        for path in gone {
            self.scopes.remove(&path);
            self.dirty = true;
        }
    }

    /// With `[defaults] foreign = "allow"`, lets scopes in `app.slice` that Autark's launch did not make through.
    /// A scope named `app-autark-*` is never one of them: it says it is ours, so it waits for `Admit` or stays blocked.
    fn discover_foreign(&mut self) {
        if !self.policies.foreign_allowed() {
            let before = self.scopes.len();
            self.scopes.retain(|_, scope| scope.app.is_some());
            self.dirty |= self.scopes.len() != before;
            return;
        }
        let slices: Vec<String> = self.slices.keys().cloned().collect();
        for slice in slices {
            for child in self.host.cgroup_children(&slice) {
                if child.starts_with("app-autark-") {
                    continue;
                }
                let path = format!("{slice}/{child}");
                if self.scopes.contains_key(&path) {
                    continue;
                }
                if let Some(id) = self.host.cgroup_id(&path) {
                    self.scopes.insert(
                        path.clone(),
                        Admitted {
                            id,
                            name: child,
                            path,
                            uid: 0,
                            app: None,
                            tag: None,
                        },
                    );
                    self.dirty = true;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
