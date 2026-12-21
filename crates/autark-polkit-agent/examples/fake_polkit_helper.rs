//! A stand-in for polkit's `polkit-agent-helper-1`, for the tests: it speaks the helper's protocol (see src/helper.rs)
//! and checks the answer against a password it is given, without PAM, root or polkitd. It writes what it was given to
//! a log so a test can see where the cookie and the password came from.
//!
//!   FAKE_HELPER_LOG       the log, appended to: `start`, `pid <pid>`, `argv <args>`, `env <names>`,
//!                         `tty <bool>`, `cookie <cookie>`, `answer <line>`
//!   FAKE_HELPER_PASSWORD  the password it takes (default `right`)
//!   FAKE_HELPER_MODE      ask (default): one password prompt, then SUCCESS or an error and FAILURE
//!                         info: a PAM_TEXT_INFO line first, then as ask
//!                         slow: as ask, but it sits for a minute before its verdict, as PAM does after a wrong password
//!                         silent: FAILURE at once, asking nothing
//!                         garbage: a line that isn't in the protocol

use std::io::{BufRead, Write};

fn main() {
    let log_path = std::env::var_os("FAKE_HELPER_LOG").expect("FAKE_HELPER_LOG");
    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .expect("the log");
    let mut note = |line: String| {
        writeln!(log, "{line}").expect("the log");
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    note("start".to_owned());
    note(format!("pid {}", std::process::id()));
    note(format!("argv {}", args.join(" ")));
    let mut names: Vec<String> = std::env::vars_os()
        .map(|(name, _)| name.to_string_lossy().into_owned())
        .collect();
    names.sort();
    note(format!("env {}", names.join(" ")));
    // SAFETY: isatty only reads the descriptor's state.
    note(format!("tty {}", unsafe { libc::isatty(0) } == 1));
    let password = std::env::var("FAKE_HELPER_PASSWORD").unwrap_or_else(|_| "right".to_owned());
    let mode = std::env::var("FAKE_HELPER_MODE").unwrap_or_else(|_| "ask".to_owned());

    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    let cookie = lines.next().and_then(Result::ok).unwrap_or_default();
    note(format!("cookie {cookie}"));

    let mut out = std::io::stdout().lock();
    let mut say = |line: &str| {
        writeln!(out, "{line}").expect("stdout");
        out.flush().expect("stdout");
    };
    match mode.as_str() {
        "silent" => {
            say("FAILURE");
            return;
        }
        "garbage" => {
            say("WHAT IS THIS");
            return;
        }
        "info" => say("PAM_TEXT_INFO Touch the key\\nor type"),
        _ => {}
    }
    say("PAM_PROMPT_ECHO_OFF Password: ");
    let Some(Ok(answer)) = lines.next() else {
        note("eof".to_owned());
        return;
    };
    note(format!("answer {answer}"));
    if mode == "slow" {
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
    if answer == password {
        say("SUCCESS");
    } else {
        say("PAM_ERROR_MSG Authentication failure");
        say("FAILURE");
    }
}
