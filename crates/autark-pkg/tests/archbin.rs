//! Arch's signed binaries in a private root: `autark-pkg install` and `autark-arch-run`, driven as a person would, on a
//! folder standing in for a system (`--root`). `bwrap` is a stand-in that sandboxes nothing and plays pacman, so these
//! need no network; `tests/arch-binary.sh` runs the real one.
#![cfg(feature = "cli")]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

fn put(path: &Path, contents: &str, mode: u32) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn text(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

fn path_with(first: &Path) -> String {
    format!("{}:{}", first.display(), std::env::var("PATH").unwrap())
}

/// A system folder with a private root that has one program, and a `bwrap` that only writes down what it was asked.
struct Runner {
    dir: PathBuf,
    home: PathBuf,
}

impl Runner {
    fn new(name: &str) -> Self {
        let dir = scratch(name);
        let home = dir.join("home/me");
        std::fs::create_dir_all(home.join("music")).unwrap();
        put(&dir.join("root/var/lib/autark/arch/root/usr/bin/ffmpeg"), "", 0o755);
        std::fs::create_dir_all(dir.join("root/var/lib/autark/arch/root/etc")).unwrap();
        put(&dir.join("bin/bwrap"), "#!/bin/sh\nprintf '%s\\n' \"$@\" >\"$ASKED\"\n", 0o755);
        Self { dir, home }
    }

    fn run(&self, cwd: &Path, args: &[&str]) -> (Output, String) {
        let asked = self.dir.join("asked");
        let _ = std::fs::remove_file(&asked);
        let out = Command::new(env!("CARGO_BIN_EXE_autark-arch-run"))
            .arg("--root")
            .arg(self.dir.join("root"))
            .args(args)
            .current_dir(cwd)
            .env("HOME", &self.home)
            .env("PATH", path_with(&self.dir.join("bin")))
            .env("ASKED", &asked)
            .output()
            .unwrap();
        let asked = std::fs::read_to_string(asked).unwrap_or_default().replace('\n', " ");
        (out, asked)
    }
}

#[test]
fn a_tool_runs_in_the_private_root_with_home_the_network_and_no_privileges() {
    let runner = Runner::new("run-home");
    let (out, asked) = runner.run(&runner.home.join("music"), &["ffmpeg", "-i", "a b.wav", "out.mp3"]);
    assert!(out.status.success(), "{}", text(&out));
    let arch = runner.dir.join("root/var/lib/autark/arch/root");
    let home = runner.home.display();
    for part in [
        format!("--ro-bind {}/usr /usr ", arch.display()),
        format!("--bind {home} {home} "),
        format!("--chdir {home}/music "),
        "--unshare-user ".into(),
        "--cap-drop ALL ".into(),
        "--die-with-parent ".into(),
    ] {
        assert!(asked.contains(&part), "no {part:?} in {asked}");
    }
    assert!(asked.ends_with("/usr/bin/env --default-signal=INT,QUIT /usr/bin/ffmpeg -i a b.wav out.mp3 "), "{asked}");
    assert!(!asked.contains("--unshare-net"), "the tool has the network: {asked}");
    assert_eq!(asked.matches("--bind ").count(), 1, "only home is writable: {asked}");
    assert!(!asked.contains("--new-session"), "Ctrl-C must reach the tool: {asked}");
}

#[test]
fn a_working_folder_outside_home_is_bound_too() {
    let runner = Runner::new("run-cwd");
    let other = runner.dir.join("usb");
    std::fs::create_dir_all(&other).unwrap();
    let (out, asked) = runner.run(&other, &["ffmpeg"]);
    assert!(out.status.success(), "{}", text(&out));
    let other = other.display();
    assert!(asked.contains(&format!("--bind {other} {other} ")), "{asked}");
    assert!(asked.contains(&format!("--chdir {other} ")), "{asked}");
}

/// Binding /etc or /usr over the private root's would hand the tool the system's files in place of Arch's.
#[test]
fn a_system_folder_as_the_working_folder_is_refused() {
    let runner = Runner::new("run-etc");
    for cwd in ["/etc", "/usr/share"] {
        let (out, asked) = runner.run(Path::new(cwd), &["ffmpeg"]);
        assert!(!out.status.success(), "{cwd}: {asked}");
        assert!(text(&out).contains("system folder"), "{}", text(&out));
        assert_eq!(asked, "", "nothing ran");
    }
    let (out, asked) = runner.run(Path::new("/"), &["ffmpeg"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(asked.contains("--chdir / "), "{asked}");
    assert!(!asked.contains("--bind / "), "{asked}");
}

#[test]
fn without_a_private_root_it_says_so() {
    let runner = Runner::new("run-none");
    std::fs::remove_dir_all(runner.dir.join("root/var")).unwrap();
    let (out, _) = runner.run(&runner.home.clone(), &["ffmpeg"]);
    assert!(!out.status.success());
    assert!(text(&out).contains("private Arch root"), "{}", text(&out));
}
