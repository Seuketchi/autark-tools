//! The command line as Files runs it: odd names, progress and stopping.

use std::ffi::OsString;
use std::io::Write;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const TOOL: &str = env!("CARGO_BIN_EXE_autark-archive");

fn scratch(name: &str) -> PathBuf {
    let path =
        std::env::temp_dir().join(format!("autark-archive-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

/// The paths it printed, as bytes.
fn paths(stdout: &[u8]) -> Vec<PathBuf> {
    stdout
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty() && !line.starts_with(b"progress "))
        .map(|line| PathBuf::from(OsString::from_vec(line.to_vec())))
        .collect()
}

#[test]
fn a_name_that_is_not_utf8_packs_and_unpacks_from_the_command_line() {
    let dir = scratch("bytes");
    let odd = dir.join(std::ffi::OsStr::from_bytes(b"bad\xff.txt"));
    std::fs::write(&odd, "odd").unwrap();
    let packed = Command::new(TOOL)
        .arg("compress")
        .arg(&odd)
        .output()
        .unwrap();
    assert!(
        packed.status.success(),
        "{}",
        String::from_utf8_lossy(&packed.stderr)
    );
    let archive = paths(&packed.stdout);
    let mut expected = odd.clone().into_os_string();
    expected.push(".zip");
    assert_eq!(archive, [PathBuf::from(expected)]);
    std::fs::remove_file(&odd).unwrap();
    let unpacked = Command::new(TOOL)
        .arg("extract")
        .arg(&archive[0])
        .output()
        .unwrap();
    assert!(
        unpacked.status.success(),
        "{}",
        String::from_utf8_lossy(&unpacked.stderr)
    );
    assert_eq!(paths(&unpacked.stdout), std::slice::from_ref(&odd));
    assert_eq!(std::fs::read(&odd).unwrap(), b"odd");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_cancel_line_stops_it_and_leaves_nothing() {
    let dir = scratch("cancel");
    std::fs::create_dir(dir.join("big")).unwrap();
    // Enough that packing it takes a while.
    let mut state = 0x9e37_79b9_u32;
    let noise: Vec<u8> = (0..40_000_000)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        })
        .collect();
    std::fs::write(dir.join("big/noise.bin"), noise).unwrap();
    let mut child = Command::new(TOOL)
        .arg("compress")
        .arg("--progress")
        .arg(dir.join("big"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let started = std::time::Instant::now();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"cancel\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("cancelled"));
    assert!(paths(&output.stdout).is_empty());
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    assert!(!Path::new(&dir.join("big.zip")).exists());
    std::fs::remove_dir_all(&dir).unwrap();
}
