//! The program itself, on a fake laptop (`AUTARK_AIRPLANE_ROOT`): nothing here reaches a real radio or systemd.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn put(root: &Path, path: &str, content: &str) {
    let full = root.join(path);
    fs::create_dir_all(full.parent().unwrap()).unwrap();
    fs::write(full, content).unwrap();
}

/// A laptop with Wi-Fi on and Bluetooth off.
fn laptop() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (index, kind, name, soft) in [(0, "bluetooth", "hci0", "1"), (1, "wlan", "phy0", "0")] {
        for (file, content) in [("type", kind), ("name", name), ("soft", soft), ("hard", "0")] {
            put(dir.path(), &format!("sys/class/rfkill/rfkill{index}/{file}"), content);
        }
    }
    put(dir.path(), "proc/net/tcp", "header\n");
    put(dir.path(), "proc/uptime", "1000.00 1.00\n");
    put(dir.path(), "proc/sys/kernel/random/boot_id", "boot-one\n");
    put(dir.path(), "dev/rfkill", "");
    dir
}

fn run(root: &Path, args: &[&str], ssh: bool) -> (i32, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_autark-airplane"));
    command.args(args).env("AUTARK_AIRPLANE_ROOT", root).env_remove("SSH_CONNECTION");
    if ssh {
        command.env("SSH_CONNECTION", "100.64.0.1 50000 100.72.101.5 22");
    }
    let Output { status, stdout, stderr } = command.output().unwrap();
    let text = String::from_utf8(stdout).unwrap() + &String::from_utf8(stderr).unwrap();
    (status.code().unwrap(), text)
}

fn events(root: &Path) -> usize {
    fs::read(root.join("dev/rfkill")).unwrap().len() / 8
}

#[test]
fn from_afar_it_says_what_drops_and_waits_for_yes() {
    let dir = laptop();
    let (code, text) = run(dir.path(), &["on"], true);
    assert_eq!(code, 1, "{text}");
    for part in ["Wi-Fi (phy0)", "tailnet", "SSH_CONNECTION", "--yes"] {
        assert!(text.contains(part), "no {part:?} in {text}");
    }
    assert!(!text.contains("hci0"), "Bluetooth is off already: {text}");
    assert_eq!(events(dir.path()), 0);
    assert!(!dir.path().join("timer").exists());

    let (code, text) = run(dir.path(), &["on", "--yes"], true);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("autark-airplane keep"), "{text}");
    assert_eq!(events(dir.path()), 2);
}

#[test]
fn on_status_keep_off() {
    let dir = laptop();
    let status = || run(dir.path(), &["status"], false);
    assert!(status().1.starts_with("Airplane mode: off\n"));

    let (code, text) = run(dir.path(), &["on"], false);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("tailnet"), "warned even with nobody connected: {text}");
    let (_, text) = status();
    assert!(text.starts_with("Airplane mode: on, reverts in 120 s unless kept\n"), "{text}");
    assert!(text.contains("Wi-Fi (phy0): off"), "{text}");

    let (code, text) = run(dir.path(), &["keep"], false);
    assert_eq!(code, 0, "{text}");
    assert!(status().1.starts_with("Airplane mode: on\n"));

    let (code, text) = run(dir.path(), &["off"], false);
    assert_eq!(code, 0, "{text}");
    assert!(status().1.starts_with("Airplane mode: off\n"));
    let timer = fs::read_to_string(dir.path().join("timer")).unwrap();
    assert!(timer.starts_with("arm ") && timer.contains("\ndisarm "), "{timer}");

    assert_eq!(run(dir.path(), &["off"], false).0, 0, "off twice is fine");
    assert_eq!(run(dir.path(), &["keep"], false).0, 1, "nothing to keep");
}

#[test]
fn the_timers_command_reverts_and_so_does_the_next_start_after_a_reboot() {
    let dir = laptop();
    run(dir.path(), &["on"], false);
    let timer = fs::read_to_string(dir.path().join("timer")).unwrap();
    let trial = timer.split(' ').nth(1).unwrap();
    assert_eq!(run(dir.path(), &["revert", trial], false).0, 0);
    assert!(!dir.path().join("state/airplane").exists());

    run(dir.path(), &["on"], false);
    put(dir.path(), "proc/sys/kernel/random/boot_id", "boot-two\n");
    let (code, text) = run(dir.path(), &["status"], false);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("switched back") && text.contains("Airplane mode: off"), "{text}");
}

#[test]
fn a_radio_that_is_gone_is_reported_as_waiting() {
    let dir = laptop();
    run(dir.path(), &["on"], false);
    fs::remove_dir_all(dir.path().join("sys/class/rfkill/rfkill1")).unwrap();
    let (code, text) = run(dir.path(), &["off"], false);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("phy0"), "{text}");
    let (code, text) = run(dir.path(), &["status"], false);
    assert_eq!(code, 1, "the login unit tries again: {text}");
    assert!(text.starts_with("Airplane mode: off\n") && text.contains("Waiting to switch back on: phy0"), "{text}");
    assert!(text.contains("autark-airplane forget"), "{text}");
    // What the login unit runs.
    assert_eq!(run(dir.path(), &["recover"], false).0, 1);

    assert_eq!(run(dir.path(), &["forget", "hci9"], false).0, 1);
    let (code, text) = run(dir.path(), &["forget", "phy0"], false);
    assert_eq!(code, 0, "{text}");
    assert_eq!(run(dir.path(), &["recover"], false).0, 0);
    assert_eq!(run(dir.path(), &["status"], false).0, 0);
}

#[test]
fn anything_else_is_a_usage_error_that_changes_nothing() {
    let dir = laptop();
    for args in [&[][..], &["toggle"], &["on", "--force"], &["off", "--yes"], &["revert"], &["forget"]] {
        let (code, text) = run(dir.path(), args, false);
        assert!(code == 2 && text.contains("usage:"), "{args:?}: {code} {text}");
    }
    assert_eq!(events(dir.path()), 0);
}
