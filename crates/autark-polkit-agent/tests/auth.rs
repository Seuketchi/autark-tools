//! An authentication end to end with examples/fake_polkit_helper in place of polkit's helper: what goes where, a wrong
//! password and another try, Cancel, polkitd withdrawing it while the helper is busy, and a helper that misbehaves.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use autark_polkit_agent::auth::{Outcome, Retry, Ui, authenticate};
use autark_polkit_agent::helper::{Cancel, Helper};
use zeroize::Zeroizing;

fn fake_helper() -> PathBuf {
    // target/debug/deps/auth-… → target/debug/examples/fake_polkit_helper, which `cargo test` builds.
    let exe = std::env::current_exe().unwrap();
    // Cargo keeps test programs under target/<profile>/deps, or deeper under
    // build/<crate>/<hash>/ when a separate build directory is in use; the
    // examples are always in target/<profile>/examples.
    let fake = exe
        .ancestors()
        .map(|dir| dir.join("examples/fake_polkit_helper"))
        .find(|path| path.exists())
        .unwrap_or_else(|| {
            exe.parent()
                .unwrap()
                .parent()
                .unwrap()
                .join("examples/fake_polkit_helper")
        });
    assert!(
        fake.exists(),
        "{} isn't built: run the whole `cargo test -p autark-polkit-agent`, which builds the examples",
        fake.display()
    );
    fake
}

struct Fake {
    dir: tempfile::TempDir,
    helper: Helper,
}

impl Fake {
    fn new(mode: &str) -> Fake {
        let dir = tempfile::tempdir().unwrap();
        let helper = Helper {
            path: fake_helper(),
            env: vec![
                (
                    OsString::from("FAKE_HELPER_LOG"),
                    dir.path().join("log").into_os_string(),
                ),
                (OsString::from("FAKE_HELPER_MODE"), OsString::from(mode)),
            ],
        };
        Fake { dir, helper }
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("log")).unwrap_or_default()
    }
}

/// What the scripted person does at each question: answer, cancel, or wait until the authentication is withdrawn.
enum Step {
    Answer(&'static str),
    Cancel,
    WaitForCancel,
}

/// A person who follows a script, and remembers what they were told.
struct Script {
    steps: VecDeque<Step>,
    cancel: Cancel,
    asked: Vec<(String, bool)>,
    said: Vec<(String, bool)>,
    retries: Vec<Retry>,
}

impl Script {
    fn new(steps: Vec<Step>, cancel: &Cancel) -> Script {
        Script {
            steps: steps.into(),
            cancel: cancel.clone(),
            asked: Vec::new(),
            said: Vec::new(),
            retries: Vec::new(),
        }
    }
}

impl Ui for Script {
    fn ask(&mut self, prompt: &str, echo: bool) -> Option<Zeroizing<String>> {
        self.asked.push((prompt.to_owned(), echo));
        match self
            .steps
            .pop_front()
            .expect("asked more than the script says")
        {
            Step::Answer(text) => Some(Zeroizing::new(text.to_owned())),
            Step::Cancel => None,
            Step::WaitForCancel => {
                let (send, receive) = std::sync::mpsc::channel::<()>();
                let send = std::sync::Mutex::new(Some(send));
                self.cancel
                    .on_cancel(move || drop(send.lock().unwrap().take()));
                let _ = receive.recv();
                None
            }
        }
    }

    fn say(&mut self, text: &str, error: bool) {
        self.said.push((text.to_owned(), error));
    }

    fn retry(&mut self, why: Retry) {
        self.retries.push(why);
    }
}

fn user() -> String {
    "alice".to_owned()
}

#[test]
fn the_right_password_authenticates_with_cookie_and_password_on_stdin_only() {
    let fake = Fake::new("ask");
    let cancel = Cancel::default();
    let mut ui = Script::new(vec![Step::Answer("right")], &cancel);
    let outcome = authenticate(&fake.helper, &user(), "cookie-1", &mut ui, &cancel);
    assert_eq!(outcome, Outcome::Authenticated);
    assert_eq!(ui.asked, vec![("Password: ".to_owned(), false)]);
    let log = fake.log();
    // argv is the user name alone: no cookie, no password.
    assert_eq!(
        log.lines()
            .filter(|line| !line.starts_with("env "))
            .collect::<Vec<_>>(),
        vec![
            "start",
            &format!("pid {}", pid(&log)),
            "argv alice",
            "tty false",
            "cookie cookie-1",
            "answer right"
        ],
        "{log}"
    );
}

#[test]
fn a_wrong_password_is_said_and_asked_again() {
    let fake = Fake::new("ask");
    let cancel = Cancel::default();
    let mut ui = Script::new(vec![Step::Answer("wrong"), Step::Answer("right")], &cancel);
    let outcome = authenticate(&fake.helper, &user(), "cookie-2", &mut ui, &cancel);
    assert_eq!(outcome, Outcome::Authenticated);
    assert_eq!(ui.retries, vec![Retry::Failed]);
    assert_eq!(ui.said, vec![("Authentication failure".to_owned(), true)]);
    assert_eq!(ui.asked.len(), 2);
    let log = fake.log();
    assert_eq!(log.matches("start").count(), 2, "{log}");
    assert_eq!(log.matches("cookie cookie-2").count(), 2, "{log}");
}

#[test]
fn what_pam_says_before_asking_is_passed_on() {
    let fake = Fake::new("info");
    let cancel = Cancel::default();
    let mut ui = Script::new(vec![Step::Answer("right")], &cancel);
    assert_eq!(
        authenticate(&fake.helper, &user(), "c", &mut ui, &cancel),
        Outcome::Authenticated
    );
    assert_eq!(ui.said, vec![("Touch the key\nor type".to_owned(), false)]);
}

#[test]
fn cancel_ends_it_and_the_helper() {
    let fake = Fake::new("ask");
    let cancel = Cancel::default();
    let mut ui = Script::new(vec![Step::Cancel], &cancel);
    assert_eq!(
        authenticate(&fake.helper, &user(), "c", &mut ui, &cancel),
        Outcome::Cancelled
    );
    // The helper got no answer, and it is gone (ended and reaped) by the time the authentication returns.
    let log = fake.log();
    assert!(!log.contains("answer"), "{log}");
    assert!(
        !Path::new(&format!("/proc/{}", pid(&log))).exists(),
        "the helper is still there"
    );
}

#[test]
fn polkitd_withdrawing_it_while_asking_ends_it() {
    let fake = Fake::new("ask");
    let cancel = Cancel::default();
    let mut ui = Script::new(vec![Step::WaitForCancel], &cancel);
    let canceller = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        canceller.cancel();
    });
    assert_eq!(
        authenticate(&fake.helper, &user(), "c", &mut ui, &cancel),
        Outcome::Withdrawn
    );
}

#[test]
fn polkitd_withdrawing_it_while_the_helper_is_busy_ends_the_helper() {
    let fake = Fake::new("slow");
    let cancel = Cancel::default();
    let mut ui = Script::new(vec![Step::Answer("right")], &cancel);
    let canceller = cancel.clone();
    let log = fake.dir.path().join("log");
    std::thread::spawn(move || {
        wait_until(
            || {
                std::fs::read_to_string(&log)
                    .unwrap_or_default()
                    .contains("answer")
            },
            "the answer",
        );
        canceller.cancel();
    });
    let started = Instant::now();
    assert_eq!(
        authenticate(&fake.helper, &user(), "c", &mut ui, &cancel),
        Outcome::Withdrawn
    );
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "the helper was waited out, not ended"
    );
    assert!(
        !Path::new(&format!("/proc/{}", pid(&fake.log()))).exists(),
        "the helper is still there"
    );
}

#[test]
fn a_helper_that_gives_up_without_asking_is_a_failure_not_a_loop() {
    let fake = Fake::new("silent");
    let cancel = Cancel::default();
    let mut ui = Script::new(vec![], &cancel);
    assert!(matches!(
        authenticate(&fake.helper, &user(), "c", &mut ui, &cancel),
        Outcome::Failed(_)
    ));
    assert_eq!(fake.log().matches("start").count(), 1);
}

#[test]
fn a_helper_outside_the_protocol_is_a_failure() {
    let fake = Fake::new("garbage");
    let cancel = Cancel::default();
    let mut ui = Script::new(vec![], &cancel);
    assert!(matches!(
        authenticate(&fake.helper, &user(), "c", &mut ui, &cancel),
        Outcome::Failed(_)
    ));
}

#[test]
fn a_missing_helper_is_a_failure() {
    let helper = Helper {
        path: Path::new("/nonexistent/polkit-agent-helper-1").to_owned(),
        env: Vec::new(),
    };
    let cancel = Cancel::default();
    let mut ui = Script::new(vec![], &cancel);
    assert!(matches!(
        authenticate(&helper, &user(), "c", &mut ui, &cancel),
        Outcome::Failed(_)
    ));
}

#[test]
fn an_answer_the_helper_would_misread_never_reaches_it() {
    let fake = Fake::new("ask");
    let cancel = Cancel::default();
    let long = "a".repeat(512);
    let long: &'static str = Box::leak(long.into_boxed_str());
    let mut ui = Script::new(
        vec![
            Step::Answer("wrong\nright"),
            Step::Answer("wrong\rright"),
            Step::Answer("wrong\0right"),
            Step::Answer(long),
            Step::Answer("right"),
        ],
        &cancel,
    );
    assert_eq!(
        authenticate(&fake.helper, &user(), "c", &mut ui, &cancel),
        Outcome::Authenticated
    );
    let log = fake.log();
    let answers: Vec<&str> = log
        .lines()
        .filter(|line| line.starts_with("answer"))
        .collect();
    assert_eq!(answers, vec!["answer right"], "{log}");
    assert_eq!(ui.retries, vec![Retry::Refused; 4]);
}

#[test]
fn an_answer_just_under_the_limit_is_sent() {
    let fake = Fake::new("ask");
    let cancel = Cancel::default();
    let long: &'static str = Box::leak("a".repeat(511).into_boxed_str());
    let mut ui = Script::new(vec![Step::Answer(long), Step::Answer("right")], &cancel);
    assert_eq!(
        authenticate(&fake.helper, &user(), "c", &mut ui, &cancel),
        Outcome::Authenticated
    );
    assert!(fake.log().contains(&format!("answer {long}")));
    assert_eq!(ui.retries, vec![Retry::Failed]);
}

#[test]
fn the_helper_gets_the_locale_and_nothing_else_of_the_agents_environment() {
    let fake = Fake::new("ask");
    let cancel = Cancel::default();
    let mut ui = Script::new(vec![Step::Answer("right")], &cancel);
    assert_eq!(
        authenticate(&fake.helper, &user(), "c", &mut ui, &cancel),
        Outcome::Authenticated
    );
    // The test's own environment has PATH, HOME and the rest; none of it may reach the helper.
    assert!(std::env::var_os("PATH").is_some());
    let log = fake.log();
    let names: Vec<&str> = log
        .lines()
        .find_map(|line| line.strip_prefix("env"))
        .unwrap_or_else(|| panic!("no env line in {log}"))
        .split_whitespace()
        .collect();
    let allowed = |name: &&str| {
        *name == "LANG" || name.starts_with("LC_") || name.starts_with("FAKE_HELPER_")
    };
    assert!(names.iter().all(allowed), "the helper was given {names:?}");
    assert!(names.contains(&"FAKE_HELPER_LOG"), "{names:?}");
}

#[test]
fn an_authentication_withdrawn_before_it_starts_runs_no_helper() {
    let fake = Fake::new("ask");
    let cancel = Cancel::default();
    cancel.cancel();
    let mut ui = Script::new(vec![], &cancel);
    assert_eq!(
        authenticate(&fake.helper, &user(), "c", &mut ui, &cancel),
        Outcome::Withdrawn
    );
    assert_eq!(fake.log(), "");
}

/// The pid the (first) fake helper logged.
fn pid(log: &str) -> u32 {
    log.lines()
        .find_map(|line| line.strip_prefix("pid "))
        .and_then(|pid| pid.parse().ok())
        .unwrap_or_else(|| panic!("no pid in {log}"))
}

fn wait_until(done: impl Fn() -> bool, what: &str) {
    let started = Instant::now();
    while !done() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "waited too long for {what}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}
