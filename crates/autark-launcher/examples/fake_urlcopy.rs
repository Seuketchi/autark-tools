//! Copies a link with tracking parameters, then reads the clipboard back and says what it holds (`fake_urlcopy --private-bus`),
//! so the launcher's Clean URL can be seen at work in the look harness. It runs only in the harness's private session, with
//! `wl-copy` and `wl-paste`, and writes to stderr (the harness keeps it in `fake_urlcopy.log`).

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Duration;

fn main() {
    let private = std::env::args().any(|arg| arg == "--private-bus")
        && std::env::var("XDG_RUNTIME_DIR").is_ok_and(|runtime| runtime.starts_with("/tmp/lk."));
    if !private {
        eprintln!(
            "fake_urlcopy: refusing to touch a clipboard outside the look harness (pass --private-bus)"
        );
        std::process::exit(2);
    }
    // The launcher is up a moment after the fakes are.
    std::thread::sleep(Duration::from_secs(3));
    let link = "https://example.com/article?utm_source=news&id=7&fbclid=abc123#top";
    let mut copy = Command::new("wl-copy")
        .stdin(Stdio::piped())
        .spawn()
        .expect("wl-copy");
    copy.stdin
        .take()
        .expect("stdin")
        .write_all(link.as_bytes())
        .expect("write");
    let _ = copy.wait();
    eprintln!("copied:   {link}");
    std::thread::sleep(Duration::from_secs(3));
    let out = Command::new("wl-paste")
        .arg("--no-newline")
        .output()
        .expect("wl-paste");
    eprintln!("clipboard now: {}", String::from_utf8_lossy(&out.stdout));
}
