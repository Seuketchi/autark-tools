//! Every refusal to run is a failure: the exit status says so, not only the message.

use std::process::Command;

/// Runs autark-pkg on the live system (`--root /`), where a command that changes it needs root.
fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_autark-pkg"))
        .args(args)
        .output()
        .expect("autark-pkg should start")
}

#[test]
fn a_command_that_changes_the_system_exits_non_zero_for_a_non_root_user() {
    // `kill -0 1` style checks are no help here: ask the process itself.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    for command in [
        "build", "install", "remove", "upgrade", "rollback", "arch", "refresh", "import", "keygen",
        "clean",
    ] {
        let out = run(&[command, "hexedit"]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success(),
            "`{command}` exited {:?}: {stderr}",
            out.status.code()
        );
        assert!(stderr.contains("run it as root"), "`{command}`: {stderr}");
    }
}

#[test]
fn clean_takes_no_names_and_says_so() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("clean-names-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_autark-pkg"))
        .arg("--root")
        .arg(&root)
        .arg("--recipes")
        .arg(&root)
        .args(["-n", "clean", "zlib"])
        .output()
        .expect("autark-pkg should start");
    std::fs::remove_dir_all(&root).unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "exited 0: {stderr}");
    assert!(stderr.contains("clean takes no names"), "{stderr}");
}
