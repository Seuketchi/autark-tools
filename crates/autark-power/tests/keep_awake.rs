//! autark-keep-awake ends with the process that started it, so a bar that is killed or crashes does not leave the
//! machine awake for hours.

use std::os::unix::net::UnixListener;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Whether `pid` is still a live process (a zombie waiting to be reaped counts as gone).
fn running(pid: &str) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        // The state is the field after the name, which is in brackets.
        Ok(stat) => stat
            .rsplit_once(')')
            .is_some_and(|(_, rest)| !rest.trim_start().starts_with('Z')),
        Err(_) => false,
    }
}

#[test]
fn keep_awake_ends_when_its_parent_is_killed() {
    // A system bus that takes the connection and never answers: the program waits there, holding nothing, as long as it
    // is let.
    let dir = std::env::temp_dir().join(format!("keep-awake-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("bus");
    let _ = std::fs::remove_file(&socket);
    let _bus = UnixListener::bind(&socket).unwrap();

    // A shell starts it and is killed: the program's parent is gone without a word to it.
    let mut parent = Command::new("sh")
        .args(["-c", "\"$0\" 3600 >/dev/null 2>&1 & echo $!; exec sleep 30"])
        .arg(env!("CARGO_BIN_EXE_autark-keep-awake"))
        .env(
            "DBUS_SYSTEM_BUS_ADDRESS",
            format!("unix:path={}", socket.display()),
        )
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut pid = String::new();
    std::io::BufRead::read_line(
        &mut std::io::BufReader::new(parent.stdout.take().unwrap()),
        &mut pid,
    )
    .unwrap();
    let pid = pid.trim().to_owned();
    std::thread::sleep(Duration::from_millis(500));
    assert!(running(&pid), "it should be waiting on the bus");
    parent.kill().unwrap();
    parent.wait().unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    while running(&pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let left = running(&pid);
    if left {
        let _ = Command::new("kill").arg(&pid).status();
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        !left,
        "autark-keep-awake outlived the process that started it"
    );
}
