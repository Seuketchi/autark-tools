use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};

use autark_common::launch::name_for;

use super::*;
use crate::policy::ASKED_FILE;
use crate::render::STATIC_RULESET;

const UID: u32 = 1000;
const LAUNCHER_PID: u32 = 500;
const APP_SLICE: &str = "user.slice/user-1000.slice/user@1000.service/app.slice";

fn scope_name(app: &str, random: &str) -> String {
    name_for(app, random)
}

fn scope_path(scope: &str) -> String {
    format!("{APP_SLICE}/{scope}")
}

#[derive(Default)]
struct Fake {
    scripts: Vec<String>,
    nft_fails: bool,
    /// pid -> the contents of its cgroup file, one per read (the last one stays); a queue so that a test can move a process
    /// between two reads.
    proc_cgroups: RefCell<BTreeMap<u32, VecDeque<String>>>,
    proc_uids: BTreeMap<u32, u32>,
    exes: BTreeMap<u32, String>,
    cgroups: BTreeMap<String, u64>,
    children: BTreeMap<String, Vec<String>>,
    slices: Vec<String>,
    files: RefCell<Vec<(String, String)>>,
    saved_answers: Vec<String>,
    state: RefCell<Option<String>>,
    notices: Vec<(u32, String, Option<Destination>)>,
    closed: Vec<NoticeId>,
    next_notice: u64,
    clock: RefCell<u64>,
}

impl Host for Fake {
    fn nft(&mut self, script: &str) -> Result<(), String> {
        if self.nft_fails {
            return Err("Operation not supported".into());
        }
        self.scripts.push(script.to_string());
        Ok(())
    }
    fn proc_cgroup(&self, pid: u32) -> Result<String, String> {
        let mut all = self.proc_cgroups.borrow_mut();
        let queue = all.get_mut(&pid).ok_or("no such process")?;
        Ok(if queue.len() > 1 {
            queue.pop_front().unwrap()
        } else {
            queue[0].clone()
        })
    }
    fn proc_exe(&self, pid: u32) -> Result<String, String> {
        self.exes
            .get(&pid)
            .cloned()
            .ok_or_else(|| "no such process".into())
    }
    fn proc_uid(&self, pid: u32) -> Result<u32, String> {
        self.proc_uids
            .get(&pid)
            .copied()
            .ok_or_else(|| "no such process".into())
    }
    fn cgroup_id(&self, path: &str) -> Option<u64> {
        self.cgroups.get(path).copied()
    }
    fn cgroup_children(&self, path: &str) -> Vec<String> {
        self.children.get(path).cloned().unwrap_or_default()
    }
    fn app_slices(&self) -> Vec<String> {
        self.slices.clone()
    }
    fn policy_files(&self) -> Vec<(String, String)> {
        self.files.borrow().clone()
    }
    fn save_answers(&mut self, text: &str) -> Result<(), String> {
        self.saved_answers.push(text.to_string());
        let mut files = self.files.borrow_mut();
        files.retain(|(name, _)| name != ASKED_FILE);
        files.push((ASKED_FILE.to_string(), text.to_string()));
        files.sort();
        Ok(())
    }
    fn load_state(&self) -> Option<String> {
        self.state.borrow().clone()
    }
    fn save_state(&mut self, text: &str) -> Result<(), String> {
        *self.state.borrow_mut() = Some(text.to_string());
        Ok(())
    }
    fn notify(
        &mut self,
        uid: u32,
        app: &str,
        dest: Option<Destination>,
    ) -> Result<NoticeId, String> {
        self.notices.push((uid, app.to_string(), dest));
        self.next_notice += 1;
        Ok(NoticeId(self.next_notice))
    }
    fn close_notice(&mut self, id: NoticeId) {
        self.closed.push(id);
    }
    fn now(&self) -> u64 {
        *self.clock.borrow()
    }
    fn log(&self, _line: &str) {}
}

fn engine() -> Engine<Fake> {
    let mut fake = Fake::default();
    fake.exes
        .insert(LAUNCHER_PID, "/usr/bin/autark-launcher".into());
    fake.cgroups.insert(APP_SLICE.into(), 40);
    Engine::new(fake)
}

/// Puts a process in the scope of an app, as `launch` does before it calls `Admit`, and returns the scope's name.
fn spawn(e: &mut Engine<Fake>, pid: u32, app: &str, random: &str, id: u64) -> String {
    let scope = scope_name(app, random);
    let h = e.host_mut();
    let cgroup = format!("0::/{}\n", scope_path(&scope));
    h.proc_cgroups
        .borrow_mut()
        .insert(pid, VecDeque::from([cgroup]));
    h.proc_uids.insert(pid, UID);
    h.cgroups.insert(scope_path(&scope), id);
    h.children
        .entry(APP_SLICE.into())
        .or_default()
        .push(scope.clone());
    scope
}

fn caller() -> Caller {
    Caller {
        uid: UID,
        pid: LAUNCHER_PID,
    }
}

fn last_script(e: &Engine<Fake>) -> String {
    e.host().scripts.last().cloned().unwrap_or_default()
}

/// Whether any script put a scope into the verdict map: a denial never does, though it may watch the app.slice.
fn admitted_anything(e: &Engine<Fake>) -> bool {
    e.host()
        .scripts
        .iter()
        .any(|script| script.contains("add element inet autark app_net"))
}

fn set_policy(e: &mut Engine<Fake>, text: &str) {
    *e.host_mut().files.borrow_mut() = vec![("10-owner.toml".to_string(), text.to_string())];
}

// ---- Admit: who may call, and what the scope has to be ----

#[test]
fn an_unknown_app_is_admitted_to_its_ask_chain_and_its_slice_is_looked_at() {
    let mut e = engine();
    let scope = spawn(&mut e, 700, "firefox", "1a2b3c4d", 100);
    e.admit(caller(), &scope, 700).unwrap();
    let script = last_script(&e);
    assert!(
        script.contains("add element inet autark app_slices { 40 }"),
        "{script}"
    );
    assert!(script.contains("100 : goto app_ask_"), "{script}");
    assert!(matches!(e.verdict_of(&scope), Some(Verdict::Ask { .. })));
}

#[test]
fn an_app_with_a_policy_gets_its_verdict_at_once() {
    let mut e = engine();
    set_policy(
        &mut e,
        "[apps]\nfirefox = \"allow\"\nsyncthing = \"lan\"\nmpv = \"block\"\n",
    );
    e.start().unwrap();
    let a = spawn(&mut e, 700, "firefox", "00000001", 100);
    let b = spawn(&mut e, 701, "syncthing", "00000002", 101);
    let c = spawn(&mut e, 702, "mpv", "00000003", 102);
    for (pid, scope) in [(700, &a), (701, &b), (702, &c)] {
        e.admit(caller(), scope, pid).unwrap();
    }
    assert_eq!(e.verdict_of(&a), Some(Verdict::Accept));
    assert_eq!(e.verdict_of(&b), Some(Verdict::Lan));
    assert_eq!(e.verdict_of(&c), Some(Verdict::Block));
    let script = last_script(&e);
    assert!(
        script.contains("100 : accept, 101 : goto app_lan, 102 : goto app_block"),
        "{script}"
    );
    assert!(!script.contains("ask_"), "nobody is being asked: {script}");
}

#[test]
fn a_caller_that_is_not_one_of_ours_is_denied_and_nothing_is_loaded() {
    let mut e = engine();
    let scope = spawn(&mut e, 700, "firefox", "1a2b3c4d", 100);
    e.host_mut().exes.insert(600, "/home/ada/evil".into());
    e.host_mut()
        .exes
        .insert(601, "/usr/bin/autark-launcher (deleted)evil".into());
    e.host_mut()
        .exes
        .insert(602, "/usr/bin/autark-launch-evil".into());
    e.host_mut()
        .exes
        .insert(603, "/tmp/usr/bin/autark-launcher (deleted)".into());
    for pid in [600, 601, 602, 603, 9999] {
        let result = e.admit(Caller { uid: UID, pid }, &scope, 700);
        assert!(
            matches!(result, Err(AdmitError::Denied(_))),
            "{pid}: {result:?}"
        );
    }
    assert!(!admitted_anything(&e));
    assert_eq!(e.verdict_of(&scope), None);
}

#[test]
fn every_program_that_starts_apps_may_call() {
    for exe in ALLOWED_CALLERS {
        let mut e = engine();
        e.host_mut().exes.insert(LAUNCHER_PID, exe.to_string());
        let scope = spawn(&mut e, 700, "firefox", "1a2b3c4d", 100);
        e.admit(caller(), &scope, 700).unwrap();
    }
}

#[test]
fn a_scope_that_is_not_named_like_ours_is_denied() {
    let mut e = engine();
    for scope in [
        "app-evil-1a2b3c4d.scope",
        "app-autark-fire\\x66ox-1a2b3c4d.scope",
        "app-autark-firefox-XYZ.scope",
        "../x.scope",
        "",
    ] {
        let result = e.admit(caller(), scope, 700);
        assert!(
            matches!(result, Err(AdmitError::Denied(_))),
            "{scope}: {result:?}"
        );
    }
}

#[test]
fn a_pid_that_is_not_in_the_named_scope_is_denied() {
    let mut e = engine();
    let real = spawn(&mut e, 700, "firefox", "1a2b3c4d", 100);
    let other = spawn(&mut e, 701, "trusted-app", "00000009", 101);
    // pid 700 sits in firefox's scope; claiming that it is in trusted-app's scope is a lie
    assert!(matches!(
        e.admit(caller(), &other, 700),
        Err(AdmitError::Denied(_))
    ));
    assert!(matches!(
        e.admit(caller(), &real, 701),
        Err(AdmitError::Denied(_))
    ));
    assert!(!admitted_anything(&e));
}

#[test]
fn a_pid_outside_app_slice_is_denied() {
    let mut e = engine();
    let scope = scope_name("firefox", "1a2b3c4d");
    for cgroup in [
        "0::/user.slice/user-1000.slice/session-3.scope\n",
        "0::/user.slice/user-1000.slice/user@1000.service/session.slice/pipewire.service\n",
        "0::/\n",
        "1:name=systemd:/x\n",
    ] {
        e.host_mut()
            .proc_cgroups
            .borrow_mut()
            .insert(700, VecDeque::from([cgroup.to_string()]));
        e.host_mut().proc_uids.insert(700, UID);
        assert!(
            matches!(e.admit(caller(), &scope, 700), Err(AdmitError::Denied(_))),
            "{cgroup}"
        );
    }
}

#[test]
fn a_scope_of_another_user_is_denied() {
    let mut e = engine();
    let scope = spawn(&mut e, 700, "firefox", "1a2b3c4d", 100);
    // user 1001 calls about a process that sits in user 1000's scope
    let result = e.admit(
        Caller {
            uid: 1001,
            pid: LAUNCHER_PID,
        },
        &scope,
        700,
    );
    assert!(matches!(result, Err(AdmitError::Denied(_))), "{result:?}");
    // the process belongs to someone else than the scope's user
    e.host_mut().proc_uids.insert(700, 0);
    assert!(matches!(
        e.admit(caller(), &scope, 700),
        Err(AdmitError::Denied(_))
    ));
}

#[test]
fn a_process_that_moves_while_it_is_checked_is_denied() {
    let mut e = engine();
    let scope = spawn(&mut e, 700, "firefox", "1a2b3c4d", 100);
    let elsewhere = "0::/user.slice/user-1000.slice/session-3.scope\n".to_string();
    e.host_mut()
        .proc_cgroups
        .borrow_mut()
        .get_mut(&700)
        .unwrap()
        .push_back(elsewhere);
    assert!(matches!(
        e.admit(caller(), &scope, 700),
        Err(AdmitError::Denied(_))
    ));
    assert_eq!(e.verdict_of(&scope), None);
}

#[test]
fn a_scope_whose_cgroup_has_no_id_is_denied() {
    let mut e = engine();
    let scope = spawn(&mut e, 700, "firefox", "1a2b3c4d", 100);
    e.host_mut().cgroups.remove(&scope_path(&scope));
    assert!(matches!(
        e.admit(caller(), &scope, 700),
        Err(AdmitError::Denied(_))
    ));
}

#[test]
fn when_nft_refuses_the_scope_is_not_admitted_and_the_caller_hears_of_it() {
    let mut e = engine();
    let scope = spawn(&mut e, 700, "firefox", "1a2b3c4d", 100);
    e.host_mut().nft_fails = true;
    assert!(matches!(
        e.admit(caller(), &scope, 700),
        Err(AdmitError::Nft(_))
    ));
    assert_eq!(e.verdict_of(&scope), None);
    e.host_mut().nft_fails = false;
    e.admit(caller(), &scope, 700).unwrap();
    assert!(e.verdict_of(&scope).is_some());
}

#[test]
fn admitting_a_scope_twice_changes_nothing() {
    let mut e = engine();
    let scope = spawn(&mut e, 700, "firefox", "1a2b3c4d", 100);
    e.admit(caller(), &scope, 700).unwrap();
    let before = e.verdict_of(&scope);
    e.admit(caller(), &scope, 700).unwrap();
    assert_eq!(e.verdict_of(&scope), before);
}

#[test]
fn what_a_caller_chose_never_reaches_nft() {
    let mut e = engine();
    let scope = spawn(&mut e, 700, "evil\"; flush ruleset; \"", "1a2b3c4d", 100);
    e.admit(caller(), &scope, 700).unwrap();
    let script = last_script(&e);
    assert!(!script.contains("flush ruleset"), "{script}");
    assert!(!script.contains("evil"), "{script}");
}

// ---- Asking ----

fn dest() -> Option<Destination> {
    Some(Destination {
        ip: "93.184.216.34".parse().unwrap(),
        port: Some(443),
        tcp: true,
    })
}

fn tag_of(e: &Engine<Fake>, scope: &str) -> u32 {
    match e.verdict_of(scope) {
        Some(Verdict::Ask { tag }) => tag,
        other => panic!("expected an ask, got {other:?}"),
    }
}

#[test]
fn the_first_packet_of_an_unknown_app_raises_one_notice() {
    let mut e = engine();
    let scope = spawn(&mut e, 700, "firefox", "1a2b3c4d", 100);
    e.admit(caller(), &scope, 700).unwrap();
    let tag = tag_of(&e, &scope);
    e.ask_packet(tag, dest());
    e.ask_packet(tag, dest());
    assert_eq!(e.host().notices, vec![(UID, "firefox".to_string(), dest())]);
}

#[test]
fn a_packet_with_an_unknown_tag_asks_nothing() {
    let mut e = engine();
    e.ask_packet(12345, dest());
    assert!(e.host().notices.is_empty());
}

#[test]
fn a_dismissed_notice_saves_nothing_and_the_app_stays_asked() {
    let mut e = engine();
    let scope = spawn(&mut e, 700, "firefox", "1a2b3c4d", 100);
    e.admit(caller(), &scope, 700).unwrap();
    let tag = tag_of(&e, &scope);
    e.ask_packet(tag, dest());
    e.notice_event(NoticeEvent::Dismissed { id: NoticeId(1) });
    assert!(
        e.host().saved_answers.is_empty(),
        "a dismissal is not an answer"
    );
    assert_eq!(e.verdict_of(&scope), Some(Verdict::Ask { tag }));
    let scripts = e.host().scripts.len();
    e.tick();
    assert_eq!(e.host().scripts.len(), scripts, "the rules did not change");
}

#[test]
fn a_dismissed_app_is_asked_again_only_after_the_cooldown() {
    let mut e = engine();
    let scope = spawn(&mut e, 700, "firefox", "1a2b3c4d", 100);
    e.admit(caller(), &scope, 700).unwrap();
    let tag = tag_of(&e, &scope);
    e.ask_packet(tag, dest());
    e.notice_event(NoticeEvent::Dismissed { id: NoticeId(1) });
    *e.host().clock.borrow_mut() += ASK_COOLDOWN - 1;
    e.ask_packet(tag, dest());
    assert_eq!(e.host().notices.len(), 1);
    *e.host().clock.borrow_mut() += 1;
    e.ask_packet(tag, dest());
    assert_eq!(e.host().notices.len(), 2);
}

#[test]
fn an_unanswered_notice_counts_as_dismissed_after_its_time() {
    let mut e = engine();
    let scope = spawn(&mut e, 700, "firefox", "1a2b3c4d", 100);
    e.admit(caller(), &scope, 700).unwrap();
    let tag = tag_of(&e, &scope);
    e.ask_packet(tag, dest());
    *e.host().clock.borrow_mut() += NOTICE_TTL + ASK_COOLDOWN;
    e.tick();
    assert_eq!(e.host().closed, vec![NoticeId(1)]);
    e.ask_packet(tag, dest());
    assert_eq!(e.host().notices.len(), 2);
    assert!(e.host().saved_answers.is_empty());
}

#[test]
fn allow_is_saved_and_the_scope_is_opened_and_its_ask_chain_deleted() {
    let mut e = engine();
    let scope = spawn(&mut e, 700, "firefox", "1a2b3c4d", 100);
    e.admit(caller(), &scope, 700).unwrap();
    let tag = tag_of(&e, &scope);
    e.ask_packet(tag, dest());
    e.notice_event(NoticeEvent::Answered {
        id: NoticeId(1),
        policy: Policy::Allow,
    });
    assert_eq!(e.host().saved_answers.len(), 1);
    assert!(
        e.host().saved_answers[0].contains("firefox = \"allow\""),
        "{}",
        e.host().saved_answers[0]
    );
    assert_eq!(e.verdict_of(&scope), Some(Verdict::Accept));
    let script = last_script(&e);
    assert!(script.contains("100 : accept"), "{script}");
    assert!(
        script.contains(&format!("delete chain inet autark app_ask_{tag}")),
        "{script}"
    );
}

#[test]
fn local_only_and_block_are_answers_too() {
    for (policy, verdict) in [(Policy::Lan, Verdict::Lan), (Policy::Block, Verdict::Block)] {
        let mut e = engine();
        let scope = spawn(&mut e, 700, "firefox", "1a2b3c4d", 100);
        e.admit(caller(), &scope, 700).unwrap();
        e.ask_packet(tag_of(&e, &scope), dest());
        e.notice_event(NoticeEvent::Answered {
            id: NoticeId(1),
            policy,
        });
        assert_eq!(e.verdict_of(&scope), Some(verdict));
    }
}

#[test]
fn an_answer_applies_to_every_scope_of_the_app_and_to_the_next_one() {
    let mut e = engine();
    let a = spawn(&mut e, 700, "firefox", "00000001", 100);
    let b = spawn(&mut e, 701, "firefox", "00000002", 101);
    e.admit(caller(), &a, 700).unwrap();
    e.admit(caller(), &b, 701).unwrap();
    let (ta, tb) = (tag_of(&e, &a), tag_of(&e, &b));
    assert_ne!(ta, tb);
    e.ask_packet(ta, dest());
    e.ask_packet(tb, dest());
    assert_eq!(e.host().notices.len(), 1, "one app, one question");
    e.notice_event(NoticeEvent::Answered {
        id: NoticeId(1),
        policy: Policy::Lan,
    });
    assert_eq!(e.verdict_of(&a), Some(Verdict::Lan));
    assert_eq!(e.verdict_of(&b), Some(Verdict::Lan));
    let c = spawn(&mut e, 702, "firefox", "00000003", 102);
    e.admit(caller(), &c, 702).unwrap();
    assert_eq!(e.verdict_of(&c), Some(Verdict::Lan));
}

#[test]
fn an_answer_to_a_notice_nobody_asked_is_ignored() {
    let mut e = engine();
    let scope = spawn(&mut e, 700, "firefox", "1a2b3c4d", 100);
    e.admit(caller(), &scope, 700).unwrap();
    e.notice_event(NoticeEvent::Answered {
        id: NoticeId(77),
        policy: Policy::Allow,
    });
    assert!(e.host().saved_answers.is_empty());
    assert!(matches!(e.verdict_of(&scope), Some(Verdict::Ask { .. })));
}

#[test]
fn an_answer_that_cannot_be_saved_changes_nothing() {
    let mut e = engine();
    let scope = spawn(&mut e, 700, "firefox", "1a2b3c4d", 100);
    e.admit(caller(), &scope, 700).unwrap();
    e.ask_packet(tag_of(&e, &scope), dest());
    // an asked file that cannot be read back is never overwritten
    *e.host_mut().files.borrow_mut() = vec![(ASKED_FILE.to_string(), "[apps\n".to_string())];
    e.notice_event(NoticeEvent::Answered {
        id: NoticeId(1),
        policy: Policy::Allow,
    });
    assert!(e.host().saved_answers.is_empty());
    assert!(matches!(e.verdict_of(&scope), Some(Verdict::Ask { .. })));
}

// ---- The sweep ----

#[test]
fn a_scope_that_is_gone_leaves_the_map() {
    let mut e = engine();
    let scope = spawn(&mut e, 700, "firefox", "1a2b3c4d", 100);
    let other = spawn(&mut e, 701, "vlc", "00000002", 101);
    e.admit(caller(), &scope, 700).unwrap();
    e.admit(caller(), &other, 701).unwrap();
    e.host_mut().cgroups.remove(&scope_path(&scope));
    e.tick();
    assert_eq!(e.verdict_of(&scope), None);
    assert!(e.verdict_of(&other).is_some());
    let script = last_script(&e);
    assert!(
        !script.contains("100 :") && script.contains("101 :"),
        "{script}"
    );
}

#[test]
fn a_cgroup_id_that_changed_is_a_different_cgroup() {
    let mut e = engine();
    let scope = spawn(&mut e, 700, "firefox", "1a2b3c4d", 100);
    e.admit(caller(), &scope, 700).unwrap();
    e.host_mut().cgroups.insert(scope_path(&scope), 999);
    e.tick();
    assert_eq!(
        e.verdict_of(&scope),
        None,
        "the old id must not stay in the map"
    );
}

#[test]
fn a_changed_policy_file_changes_the_admitted_scopes() {
    let mut e = engine();
    set_policy(&mut e, "[apps]\nfirefox = \"block\"\n");
    e.start().unwrap();
    let scope = spawn(&mut e, 700, "firefox", "1a2b3c4d", 100);
    e.admit(caller(), &scope, 700).unwrap();
    assert_eq!(e.verdict_of(&scope), Some(Verdict::Block));
    set_policy(&mut e, "[apps]\nfirefox = \"allow\"\n");
    e.tick();
    assert_eq!(e.verdict_of(&scope), Some(Verdict::Accept));
    // a policy that disappears sends the app back to being asked about
    set_policy(&mut e, "");
    e.tick();
    assert!(matches!(e.verdict_of(&scope), Some(Verdict::Ask { .. })));
}

#[test]
fn an_unchanged_world_loads_nothing() {
    let mut e = engine();
    let scope = spawn(&mut e, 700, "firefox", "1a2b3c4d", 100);
    e.admit(caller(), &scope, 700).unwrap();
    let before = e.host().scripts.len();
    e.tick();
    e.tick();
    assert_eq!(e.host().scripts.len(), before);
}

#[test]
fn a_new_app_slice_is_watched_and_a_gone_one_is_dropped() {
    let mut e = engine();
    e.host_mut().slices = vec![APP_SLICE.to_string()];
    e.tick();
    assert!(last_script(&e).contains("app_slices { 40 }"));
    e.host_mut().slices.clear();
    e.host_mut().cgroups.remove(APP_SLICE);
    e.tick();
    assert!(!last_script(&e).contains("add element inet autark app_slices"));
}

#[test]
fn a_rule_set_that_did_not_load_is_tried_again() {
    let mut e = engine();
    set_policy(&mut e, "[apps]\nfirefox = \"block\"\n");
    e.start().unwrap();
    let scope = spawn(&mut e, 700, "firefox", "1a2b3c4d", 100);
    e.admit(caller(), &scope, 700).unwrap();
    set_policy(&mut e, "[apps]\nfirefox = \"allow\"\n");
    e.host_mut().nft_fails = true;
    e.tick();
    e.host_mut().nft_fails = false;
    e.tick();
    assert!(last_script(&e).contains("100 : accept"));
}

// ---- Scopes that are not ours ----

fn with_foreign_children(e: &mut Engine<Fake>) {
    let h = e.host_mut();
    h.slices = vec![APP_SLICE.to_string()];
    h.children.insert(
        APP_SLICE.into(),
        vec![
            "app-flatpak-org.x.App-123.scope".into(),
            "app-autark-late-1a2b3c4d.scope".into(),
            "app-autark-notaname.scope".into(),
        ],
    );
    for (i, name) in [
        "app-flatpak-org.x.App-123.scope",
        "app-autark-late-1a2b3c4d.scope",
        "app-autark-notaname.scope",
    ]
    .iter()
    .enumerate()
    {
        h.cgroups.insert(scope_path(name), 300 + i as u64);
    }
}

#[test]
fn scopes_that_are_not_ours_are_let_through_by_default_but_never_one_that_claims_to_be() {
    // Only app-autark-* scopes are held to the catch-all: a Flatpak or a D-Bus-activated app is not.
    let mut e = engine();
    with_foreign_children(&mut e);
    e.start().unwrap();
    let script = last_script(&e);
    assert!(script.contains("300 : accept"), "{script}");
    assert!(
        !script.contains("301 :") && !script.contains("302 :"),
        "an app-autark-* scope that nobody admitted: {script}"
    );
}

#[test]
fn the_owner_can_hold_scopes_that_are_not_ours_too() {
    let mut e = engine();
    with_foreign_children(&mut e);
    set_policy(&mut e, "[defaults]\nforeign = \"block\"\n");
    e.start().unwrap();
    e.tick();
    assert!(!last_script(&e).contains("300 :"), "{}", last_script(&e));
    // and when the owner takes that back
    set_policy(&mut e, "");
    e.tick();
    assert!(last_script(&e).contains("300 : accept"));
}

#[test]
fn only_an_app_slice_is_ever_watched() {
    // The catch-all applies to everything under the watched cgroups; a cgroup that is not a user's app.slice must never
    // be one of them, whatever the host lists.
    let mut e = engine();
    for path in [
        "system.slice",
        "user.slice",
        "user.slice/user-1000.slice",
        "user.slice/user-1000.slice/user@1000.service",
        "user.slice/user-1000.slice/user@1000.service/session.slice",
        "user.slice/user-1000.slice/user@1001.service/app.slice",
        "",
    ] {
        e.host_mut().cgroups.insert(path.into(), 77);
    }
    e.host_mut().slices = vec![
        "system.slice".into(),
        "user.slice".into(),
        "user.slice/user-1000.slice".into(),
        "user.slice/user-1000.slice/user@1000.service".into(),
        "user.slice/user-1000.slice/user@1000.service/session.slice".into(),
        "user.slice/user-1000.slice/user@1001.service/app.slice".into(),
        String::new(),
        APP_SLICE.into(),
    ];
    e.start().unwrap();
    let script = last_script(&e);
    assert!(script.contains("app_slices { 40 }"), "{script}");
    assert!(!script.contains("77"), "{script}");
}

// ---- Restart ----

#[test]
fn start_loads_the_whole_ruleset_in_one_transaction() {
    let mut e = engine();
    e.start().unwrap();
    assert_eq!(e.host().scripts.len(), 1);
    let script = &e.host().scripts[0];
    assert!(
        script.starts_with(STATIC_RULESET),
        "the static rules come first"
    );
    assert!(script.contains("flush map inet autark app_net"));
}

#[test]
fn a_restart_keeps_the_scopes_that_are_still_there() {
    let mut first = engine();
    set_policy(&mut first, "[apps]\nfirefox = \"allow\"\n");
    first.start().unwrap();
    let alive = spawn(&mut first, 700, "firefox", "00000001", 100);
    let dead = spawn(&mut first, 701, "vlc", "00000002", 101);
    let reused = spawn(&mut first, 702, "mpv", "00000003", 102);
    for (pid, scope) in [(700, &alive), (701, &dead), (702, &reused)] {
        first.admit(caller(), scope, pid).unwrap();
    }
    let state = first
        .host()
        .state
        .borrow()
        .clone()
        .expect("state is kept after an admit");

    let mut second = engine();
    set_policy(&mut second, "[apps]\nfirefox = \"allow\"\n");
    *second.host().state.borrow_mut() = Some(state);
    second.host_mut().slices = vec![APP_SLICE.to_string()];
    second.host_mut().cgroups.insert(scope_path(&alive), 100);
    second.host_mut().cgroups.insert(scope_path(&reused), 555); // same name, another cgroup
    second.start().unwrap();
    assert_eq!(second.verdict_of(&alive), Some(Verdict::Accept));
    assert_eq!(second.verdict_of(&dead), None);
    assert_eq!(second.verdict_of(&reused), None);
    let script = &second.host().scripts[0];
    assert!(
        script.contains("100 : accept") && script.contains("app_slices { 40 }"),
        "{script}"
    );
    assert!(
        !script.contains("101 :") && !script.contains("102 :") && !script.contains("555"),
        "{script}"
    );
}

#[test]
fn a_state_that_is_garbage_is_ignored() {
    let mut e = engine();
    *e.host().state.borrow_mut() = Some("[[scope]]\nid = \"x\"\n\u{0}".into());
    e.start().unwrap();
    assert_eq!(e.host().scripts.len(), 1);
}

#[test]
fn a_state_naming_a_scope_that_is_not_in_app_slice_is_ignored() {
    let mut e = engine();
    e.host_mut()
        .cgroups
        .insert("system.slice/app-autark-x-00000001.scope".into(), 5);
    *e.host().state.borrow_mut() = Some(
        "next_tag = 1\n[[scope]]\nid = 5\nuid = 0\nname = \"app-autark-x-00000001.scope\"\npath = \"system.slice/app-autark-x-00000001.scope\"\n".into(),
    );
    e.start().unwrap();
    let loaded = &e.host().scripts[0][STATIC_RULESET.len()..];
    assert!(!loaded.contains("5 :"), "{loaded}");
}

// ---- Review fixes ----

#[test]
fn a_launcher_that_was_upgraded_while_running_may_still_call() {
    // /proc/<pid>/exe reads "<path> (deleted)" once the file was replaced; the running program is the one we know.
    for exe in ALLOWED_CALLERS {
        let mut e = engine();
        e.host_mut()
            .exes
            .insert(LAUNCHER_PID, format!("{exe} (deleted)"));
        let scope = spawn(&mut e, 700, "firefox", "1a2b3c4d", 100);
        e.admit(caller(), &scope, 700).unwrap();
    }
}

#[test]
fn a_denied_call_about_a_real_scope_of_the_caller_still_watches_its_app_slice() {
    // The launcher runs the app anyway when Admit fails; the slice must be watched at once, not at the next tick.
    let mut e = engine();
    let scope = spawn(&mut e, 700, "firefox", "1a2b3c4d", 100);
    e.host_mut().proc_uids.insert(700, 0); // the process is not the caller's: denied
    assert!(matches!(
        e.admit(caller(), &scope, 700),
        Err(AdmitError::Denied(_))
    ));
    assert!(
        last_script(&e).contains("app_slices { 40 }"),
        "{}",
        last_script(&e)
    );
    assert_eq!(
        e.verdict_of(&scope),
        None,
        "the scope itself is not admitted"
    );
    // a second denial changes nothing
    let loaded = e.host().scripts.len();
    let _ = e.admit(caller(), &scope, 700);
    assert_eq!(e.host().scripts.len(), loaded);
}

#[test]
fn a_scope_named_wrongly_for_a_pid_in_the_callers_app_slice_still_watches_the_slice() {
    let mut e = engine();
    let real = spawn(&mut e, 700, "firefox", "1a2b3c4d", 100);
    let other = scope_name("other", "00000009");
    assert_ne!(real, other);
    assert!(matches!(
        e.admit(caller(), &other, 700),
        Err(AdmitError::Denied(_))
    ));
    assert!(last_script(&e).contains("app_slices { 40 }"));
}

#[test]
fn a_denied_call_from_someone_else_or_about_another_users_process_watches_nothing() {
    let mut e = engine();
    let scope = spawn(&mut e, 700, "firefox", "1a2b3c4d", 100);
    // another user's call about this user's process
    let _ = e.admit(
        Caller {
            uid: 1001,
            pid: LAUNCHER_PID,
        },
        &scope,
        700,
    );
    // a pid that is not in an app.slice at all
    e.host_mut().proc_cgroups.borrow_mut().insert(
        701,
        VecDeque::from(["0::/user.slice/user-1000.slice/session-3.scope\n".to_string()]),
    );
    e.host_mut().proc_uids.insert(701, UID);
    let _ = e.admit(caller(), &scope, 701);
    assert!(e.host().scripts.is_empty());
}

#[test]
fn the_ask_chains_of_the_last_run_are_deleted_at_start() {
    let mut first = engine();
    let scope = spawn(&mut first, 700, "firefox", "1a2b3c4d", 100);
    first.admit(caller(), &scope, 700).unwrap();
    let state = first.host().state.borrow().clone().unwrap();
    let tag = tag_of(&first, &scope);

    let mut second = engine();
    *second.host().state.borrow_mut() = Some(state);
    second.start().unwrap();
    let script = &second.host().scripts[0][STATIC_RULESET.len()..];
    // made first, so that deleting a chain that is not there cannot fail the whole load
    let add = script
        .find(&format!("add chain inet autark app_ask_{tag}\n"))
        .unwrap();
    let flush = script
        .find(&format!("flush chain inet autark app_ask_{tag}\n"))
        .unwrap();
    let delete = script
        .find(&format!("delete chain inet autark app_ask_{tag}\n"))
        .unwrap();
    assert!(add < flush && flush < delete, "{script}");
}

#[test]
fn the_answers_are_in_the_file_that_sorts_before_the_owners() {
    // An owner's line in 10-owner.toml (or any later file) wins over what a notice once saved.
    assert!(
        crate::policy::ASKED_FILE < "00-example.toml"
            || crate::policy::ASKED_FILE.starts_with("00-")
    );
    assert!(crate::policy::ASKED_FILE < "10-owner.toml");
}

// ---- SetPolicy: the owner's answer from Settings ----

mod set_policy {
    use std::sync::{Arc, Mutex};

    use zbus::fdo;

    use super::*;
    use crate::gate::{Authority, Check, Limiter, SET_POLICY_ACTION, set_policy_checked};

    /// Polkit, as the tests need it: says what it was told to, and keeps what it was asked.
    struct Fake {
        answer: Result<bool, String>,
        asked: Mutex<Vec<(String, String)>>,
    }

    impl Fake {
        fn saying(answer: Result<bool, String>) -> Self {
            Self {
                answer,
                asked: Mutex::default(),
            }
        }
    }

    impl Authority for Fake {
        fn check<'a>(&'a self, sender: &'a str, action: &'a str) -> Check<'a> {
            self.asked
                .lock()
                .unwrap()
                .push((sender.to_string(), action.to_string()));
            let answer = self.answer.clone();
            Box::pin(async move { answer })
        }
    }

    fn shared() -> Arc<Mutex<Engine<super::Fake>>> {
        Arc::new(Mutex::new(engine()))
    }

    fn call(
        engine: &Arc<Mutex<Engine<super::Fake>>>,
        authority: &Fake,
        app: &str,
        policy: &str,
    ) -> fdo::Result<()> {
        async_io::block_on(set_policy_checked(
            engine.clone(),
            authority,
            &Limiter::default(),
            ":1.42",
            app,
            policy,
        ))
    }

    fn saved(engine: &Arc<Mutex<Engine<super::Fake>>>) -> Vec<String> {
        engine.lock().unwrap().host().saved_answers.clone()
    }

    #[test]
    fn without_authorization_nothing_is_saved_and_the_rules_stay() {
        let engine = shared();
        let scope = {
            let mut e = engine.lock().unwrap();
            let scope = spawn(&mut e, 700, "firefox", "1a2b3c4d", 100);
            e.admit(caller(), &scope, 700).unwrap();
            scope
        };
        let scripts = engine.lock().unwrap().host().scripts.len();
        let polkit = Fake::saying(Ok(false));
        let error = call(&engine, &polkit, "firefox", "allow").unwrap_err();
        assert!(matches!(error, fdo::Error::AccessDenied(_)), "{error:?}");
        assert!(saved(&engine).is_empty());
        let e = engine.lock().unwrap();
        assert_eq!(e.host().scripts.len(), scripts);
        assert!(matches!(e.verdict_of(&scope), Some(Verdict::Ask { .. })));
    }

    #[test]
    fn polkit_is_asked_about_the_sender_and_the_one_action() {
        let engine = shared();
        let polkit = Fake::saying(Ok(true));
        call(&engine, &polkit, "firefox", "lan").unwrap();
        assert_eq!(
            *polkit.asked.lock().unwrap(),
            vec![(":1.42".to_string(), SET_POLICY_ACTION.to_string())]
        );
        assert_eq!(SET_POLICY_ACTION, "org.autark.netpolicy.set-policy");
    }

    #[test]
    fn a_caller_waiting_on_polkit_cannot_start_a_second_check() {
        let limiter = Limiter::new(4);
        let first = limiter.enter(":1.42").expect("a place");
        assert!(limiter.enter(":1.42").is_none(), "one per caller");
        assert!(
            limiter.enter(":1.43").is_some(),
            "another caller is not held up"
        );
        drop(first);
        assert!(limiter.enter(":1.42").is_some(), "the place is given back");
    }

    #[test]
    fn only_so_many_checks_wait_on_polkit_at_once() {
        let limiter = Limiter::new(2);
        let (a, _b) = (
            limiter.enter(":1.1").unwrap(),
            limiter.enter(":1.2").unwrap(),
        );
        assert!(limiter.enter(":1.3").is_none());
        drop(a);
        assert!(limiter.enter(":1.3").is_some());
    }

    #[test]
    fn past_the_cap_the_call_is_busy_and_polkit_is_not_asked() {
        let engine = shared();
        let polkit = Fake::saying(Ok(true));
        let limiter = Limiter::new(1);
        let _other = limiter.enter(":1.9").unwrap();
        let error = async_io::block_on(set_policy_checked(
            engine.clone(),
            &polkit,
            &limiter,
            ":1.42",
            "firefox",
            "allow",
        ))
        .unwrap_err();
        assert!(
            matches!(&error, fdo::Error::Failed(why) if why == "busy"),
            "{error:?}"
        );
        assert!(polkit.asked.lock().unwrap().is_empty());
        assert!(saved(&engine).is_empty());
        // The place is given back when a call ends, whatever it ends in.
        let limiter = Limiter::new(1);
        let denied = Fake::saying(Ok(false));
        for _ in 0..2 {
            let error = async_io::block_on(set_policy_checked(
                engine.clone(),
                &denied,
                &limiter,
                ":1.42",
                "firefox",
                "allow",
            ))
            .unwrap_err();
            assert!(matches!(error, fdo::Error::AccessDenied(_)));
        }
    }

    #[test]
    fn a_check_that_could_not_be_made_refuses() {
        let engine = shared();
        let polkit = Fake::saying(Err("no polkit".into()));
        let error = call(&engine, &polkit, "firefox", "allow").unwrap_err();
        assert!(matches!(error, fdo::Error::Failed(_)), "{error:?}");
        assert!(saved(&engine).is_empty());
    }

    #[test]
    fn with_authorization_the_answer_is_saved_and_applies_to_running_scopes() {
        let engine = shared();
        let (a, b) = {
            let mut e = engine.lock().unwrap();
            let a = spawn(&mut e, 700, "firefox", "00000001", 100);
            let b = spawn(&mut e, 701, "firefox", "00000002", 101);
            e.admit(caller(), &a, 700).unwrap();
            e.admit(caller(), &b, 701).unwrap();
            (a, b)
        };
        let polkit = Fake::saying(Ok(true));
        for (word, verdict) in [
            ("allow", Verdict::Accept),
            ("lan", Verdict::Lan),
            ("tailnet", Verdict::Tailnet),
            ("block", Verdict::Block),
        ] {
            call(&engine, &polkit, "firefox", word).unwrap();
            let e = engine.lock().unwrap();
            assert_eq!(e.verdict_of(&a), Some(verdict), "{word}");
            assert_eq!(e.verdict_of(&b), Some(verdict), "{word}");
            assert!(last_script(&e).contains(": "), "the rules were loaded");
        }
        let texts = saved(&engine);
        assert_eq!(texts.len(), 4);
        assert!(texts[3].contains("firefox = \"block\""), "{}", texts[3]);
        let mut e = engine.lock().unwrap();
        let c = spawn(&mut e, 702, "firefox", "00000003", 102);
        e.admit(caller(), &c, 702).unwrap();
        assert_eq!(
            e.verdict_of(&c),
            Some(Verdict::Block),
            "and to the next one"
        );
    }

    #[test]
    fn the_other_answers_and_keys_of_the_file_are_kept() {
        let engine = shared();
        *engine.lock().unwrap().host_mut().files.borrow_mut() = vec![(
            ASKED_FILE.to_string(),
            "[apps]\nmpv = \"block\"\n[defaults]\nforeign = \"block\"\n".to_string(),
        )];
        call(&engine, &Fake::saying(Ok(true)), "firefox", "lan").unwrap();
        let text = saved(&engine).remove(0);
        assert!(text.contains("mpv = \"block\"") && text.contains("firefox = \"lan\""));
        assert!(text.contains("foreign = \"block\""), "{text}");
    }

    #[test]
    fn a_bad_app_or_a_bad_policy_is_refused_before_anyone_is_asked() {
        let engine = shared();
        let polkit = Fake::saying(Ok(true));
        let long = "a".repeat(256);
        for app in ["", "a\nb", "a\0b", long.as_str()] {
            let error = call(&engine, &polkit, app, "allow").unwrap_err();
            assert!(
                matches!(error, fdo::Error::InvalidArgs(_)),
                "{app:?} {error:?}"
            );
        }
        for policy in [
            "",
            "ask",
            "ALLOW",
            "allow ",
            "lan\n",
            "deny",
            "tailnet,block",
        ] {
            let error = call(&engine, &polkit, "firefox", policy).unwrap_err();
            assert!(
                matches!(error, fdo::Error::InvalidArgs(_)),
                "{policy:?} {error:?}"
            );
        }
        assert!(saved(&engine).is_empty());
        assert!(polkit.asked.lock().unwrap().is_empty());
    }

    #[test]
    fn a_line_in_a_later_file_wins_so_the_answer_is_not_given() {
        let engine = shared();
        *engine.lock().unwrap().host_mut().files.borrow_mut() = vec![(
            "10-owner.toml".to_string(),
            "[apps]\nfirefox = \"allow\"\n".to_string(),
        )];
        let error = call(&engine, &Fake::saying(Ok(true)), "firefox", "block").unwrap_err();
        assert!(matches!(error, fdo::Error::Failed(_)), "{error:?}");
        assert!(error.to_string().contains("10-owner.toml"), "{error}");
        assert!(saved(&engine).is_empty());
        // The same answer as the owner's file says is fine.
        call(&engine, &Fake::saying(Ok(true)), "firefox", "allow").unwrap();
    }

    #[test]
    fn an_asked_file_that_does_not_parse_is_not_overwritten() {
        let engine = shared();
        *engine.lock().unwrap().host_mut().files.borrow_mut() =
            vec![(ASKED_FILE.to_string(), "[apps\n".to_string())];
        assert!(call(&engine, &Fake::saying(Ok(true)), "firefox", "allow").is_err());
        assert!(saved(&engine).is_empty());
    }

    #[test]
    fn a_question_on_screen_for_the_app_is_closed() {
        let engine = shared();
        {
            let mut e = engine.lock().unwrap();
            let scope = spawn(&mut e, 700, "firefox", "1a2b3c4d", 100);
            e.admit(caller(), &scope, 700).unwrap();
            let tag = tag_of(&e, &scope);
            e.ask_packet(tag, dest());
        }
        call(&engine, &Fake::saying(Ok(true)), "firefox", "block").unwrap();
        assert_eq!(engine.lock().unwrap().host().closed, vec![NoticeId(1)]);
    }
}
