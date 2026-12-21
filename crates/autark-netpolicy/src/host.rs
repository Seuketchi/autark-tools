//! The real machine behind [`crate::engine::Host`]: nft, `/proc`, the cgroup filesystem, `/etc/autark/net.d` and the
//! state kept in `/run`.
//!
//! The ids are inode numbers: on a 64-bit kernel a cgroup's id (what `socket cgroupv2` compares) is the inode number
//! of its directory in cgroupfs.

#[cfg(not(target_pointer_width = "64"))]
compile_error!("a cgroup's id is its inode number only where inodes are 64 bits wide");

use std::fs;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use crate::cgroup::locate;
use crate::engine::{Host, NoticeId};
use crate::nflog::Destination;
use crate::policy::ASKED_FILE;

/// A file in `net.d` larger than this is not read: it is not a policy file.
const MAX_POLICY_FILE: u64 = 1 << 20;

/// Where things are. Tests point them into a temporary folder.
#[derive(Debug, Clone)]
pub struct Paths {
    pub cgroup_root: PathBuf,
    pub proc_root: PathBuf,
    pub policy_dir: PathBuf,
    pub state_file: PathBuf,
    pub nft: PathBuf,
}

impl Default for Paths {
    fn default() -> Self {
        Self {
            cgroup_root: "/sys/fs/cgroup".into(),
            proc_root: "/proc".into(),
            policy_dir: "/etc/autark/net.d".into(),
            state_file: "/run/autark-netpolicy/state.toml".into(),
            nft: "/usr/sbin/nft".into(),
        }
    }
}

/// Shows the notice to the user. It must not wait for the user's bus: it is called with the engine locked, while the
/// launcher waits for `Admit`.
pub trait Notifier: Send {
    fn show(&self, uid: u32, app: &str, dest: Option<Destination>) -> Result<NoticeId, String>;
    fn close(&self, id: NoticeId);
}

pub struct SystemHost {
    paths: Paths,
    started: Instant,
    notifier: Box<dyn Notifier>,
}

impl SystemHost {
    pub fn new(paths: Paths, notifier: Box<dyn Notifier>) -> Self {
        Self {
            paths,
            started: Instant::now(),
            notifier,
        }
    }
}

impl SystemHost {
    /// `path` inside the cgroup tree, if it stays inside.
    fn cgroup_dir(&self, path: &str) -> Option<PathBuf> {
        let relative = Path::new(path);
        let plain = relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)));
        (plain && !path.is_empty()).then(|| self.paths.cgroup_root.join(relative))
    }
}

impl Host for SystemHost {
    fn nft(&mut self, script: &str) -> Result<(), String> {
        let mut child = Command::new(&self.paths.nft)
            .args(["-f", "-"])
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| format!("{}: {err}", self.paths.nft.display()))?;
        let mut stdin = child.stdin.take().ok_or("no standard input")?;
        let written = stdin.write_all(script.as_bytes());
        drop(stdin);
        let output = child.wait_with_output().map_err(|err| err.to_string())?;
        if output.status.success() {
            return Ok(());
        }
        let message = String::from_utf8_lossy(&output.stderr);
        let message = message.trim();
        Err(match written {
            _ if !message.is_empty() => message.to_string(),
            Err(err) => err.to_string(),
            Ok(()) => format!("nft exited with {}", output.status),
        })
    }

    fn proc_cgroup(&self, pid: u32) -> Result<String, String> {
        fs::read_to_string(self.paths.proc_root.join(pid.to_string()).join("cgroup"))
            .map_err(|err| err.to_string())
    }

    fn proc_exe(&self, pid: u32) -> Result<String, String> {
        let target = fs::read_link(self.paths.proc_root.join(pid.to_string()).join("exe"))
            .map_err(|err| err.to_string())?;
        target
            .into_os_string()
            .into_string()
            .map_err(|_| "the path is not UTF-8".to_string())
    }

    fn proc_uid(&self, pid: u32) -> Result<u32, String> {
        fs::metadata(self.paths.proc_root.join(pid.to_string()))
            .map(|meta| meta.uid())
            .map_err(|err| err.to_string())
    }

    fn cgroup_id(&self, path: &str) -> Option<u64> {
        let meta = fs::metadata(self.cgroup_dir(path)?).ok()?;
        meta.is_dir().then(|| meta.ino())
    }

    fn cgroup_children(&self, path: &str) -> Vec<String> {
        let Some(dir) = self.cgroup_dir(path) else {
            return Vec::new();
        };
        let Ok(entries) = fs::read_dir(dir) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect()
    }

    fn app_slices(&self) -> Vec<String> {
        let mut found = Vec::new();
        for user in self.cgroup_children("user.slice") {
            let Some(uid) = user
                .strip_prefix("user-")
                .and_then(|rest| rest.strip_suffix(".slice"))
            else {
                continue;
            };
            let path = format!("user.slice/{user}/user@{uid}.service/app.slice");
            // Only the one spelling that systemd uses, with the same uid in both places.
            if locate(&format!("/{path}/probe.scope")).is_some() && self.cgroup_id(&path).is_some()
            {
                found.push(path);
            }
        }
        found
    }

    fn policy_files(&self) -> Vec<(String, String)> {
        let Ok(entries) = fs::read_dir(&self.paths.policy_dir) else {
            return Vec::new();
        };
        let mut files: Vec<(String, String)> = entries
            .flatten()
            .filter_map(|entry| {
                let meta = entry.metadata().ok()?;
                if !entry.file_type().ok()?.is_file() || meta.len() > MAX_POLICY_FILE {
                    return None;
                }
                let text = fs::read_to_string(entry.path()).ok()?;
                Some((entry.file_name().into_string().ok()?, text))
            })
            .collect();
        files.sort();
        files
    }

    fn save_answers(&mut self, text: &str) -> Result<(), String> {
        write_whole(&self.paths.policy_dir.join(ASKED_FILE), text, 0o644)
    }

    fn load_state(&self) -> Option<String> {
        fs::read_to_string(&self.paths.state_file).ok()
    }

    fn save_state(&mut self, text: &str) -> Result<(), String> {
        write_whole(&self.paths.state_file, text, 0o600)
    }

    fn notify(
        &mut self,
        uid: u32,
        app: &str,
        dest: Option<Destination>,
    ) -> Result<NoticeId, String> {
        self.notifier.show(uid, app, dest)
    }

    fn close_notice(&mut self, id: NoticeId) {
        self.notifier.close(id);
    }

    fn now(&self) -> u64 {
        self.started.elapsed().as_secs()
    }

    fn log(&self, line: &str) {
        eprintln!("autark-netpolicy: {line}");
    }
}

/// Replaces the file with `text` in one step: a reader sees the old file or the new one, never half of it.
fn write_whole(path: &Path, text: &str, mode: u32) -> Result<(), String> {
    let dir = path.parent().ok_or("no folder")?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("no file name")?;
    fs::create_dir_all(dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    let temporary = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let _ = fs::remove_file(&temporary);
    let result = (|| -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&temporary)?;
        file.write_all(text.as_bytes())?;
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        file.sync_all()?;
        fs::rename(&temporary, path)?;
        // The rename is only kept once the directory says so.
        fs::File::open(dir)?.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result.map_err(|err| format!("{}: {err}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    struct NoNotice;
    impl Notifier for NoNotice {
        fn show(&self, _: u32, _: &str, _: Option<Destination>) -> Result<NoticeId, String> {
            Err("none".into())
        }
        fn close(&self, _: NoticeId) {}
    }

    fn host(root: &Path) -> SystemHost {
        let paths = Paths {
            cgroup_root: root.join("cgroup"),
            proc_root: root.join("proc"),
            policy_dir: root.join("etc/net.d"),
            state_file: root.join("run/state.toml"),
            nft: root.join("nft"),
        };
        fs::create_dir_all(&paths.cgroup_root).unwrap();
        fs::create_dir_all(&paths.proc_root).unwrap();
        SystemHost::new(paths, Box::new(NoNotice))
    }

    fn temp() -> tempfile::TempDir {
        // TMPDIR is set by the kitchen to a folder inside the worktree.
        tempfile::tempdir().unwrap()
    }

    const SLICE: &str = "user.slice/user-1000.slice/user@1000.service/app.slice";

    #[test]
    fn a_cgroup_id_is_the_inode_of_its_directory() {
        let dir = temp();
        let h = host(dir.path());
        fs::create_dir_all(h.paths.cgroup_root.join(SLICE).join("a.scope")).unwrap();
        let expected = fs::metadata(h.paths.cgroup_root.join(SLICE).join("a.scope"))
            .unwrap()
            .ino();
        assert_eq!(h.cgroup_id(&format!("{SLICE}/a.scope")), Some(expected));
        assert_eq!(h.cgroup_id(&format!("{SLICE}/missing.scope")), None);
    }

    #[test]
    fn a_path_that_leaves_the_cgroup_tree_has_no_id() {
        let dir = temp();
        let h = host(dir.path());
        fs::create_dir_all(dir.path().join("elsewhere")).unwrap();
        assert_eq!(h.cgroup_id("../elsewhere"), None);
        assert_eq!(h.cgroup_id("/elsewhere"), None);
        assert_eq!(h.cgroup_id("a/../../elsewhere"), None);
        assert!(h.cgroup_children("..").is_empty());
    }

    #[test]
    fn a_file_is_not_a_cgroup() {
        let dir = temp();
        let h = host(dir.path());
        fs::write(h.paths.cgroup_root.join("cgroup.procs"), "").unwrap();
        assert_eq!(h.cgroup_id("cgroup.procs"), None);
    }

    #[test]
    fn children_are_the_directories() {
        let dir = temp();
        let h = host(dir.path());
        let slice = h.paths.cgroup_root.join(SLICE);
        fs::create_dir_all(slice.join("one.scope")).unwrap();
        fs::create_dir_all(slice.join("two.scope")).unwrap();
        fs::write(slice.join("cgroup.procs"), "").unwrap();
        let mut found = h.cgroup_children(SLICE);
        found.sort();
        assert_eq!(found, vec!["one.scope", "two.scope"]);
        assert!(h.cgroup_children("nothing/here").is_empty());
    }

    #[test]
    fn app_slices_are_found_for_every_user_that_has_one() {
        let dir = temp();
        let h = host(dir.path());
        let root = &h.paths.cgroup_root;
        fs::create_dir_all(root.join(SLICE)).unwrap();
        fs::create_dir_all(root.join("user.slice/user-1001.slice/user@1001.service/app.slice"))
            .unwrap();
        fs::create_dir_all(root.join("user.slice/user-1002.slice/user@1002.service/session.slice"))
            .unwrap();
        fs::create_dir_all(root.join("user.slice/user-x.slice/user@x.service/app.slice")).unwrap();
        fs::create_dir_all(root.join("user.slice/user-1003.slice/user@1004.service/app.slice"))
            .unwrap();
        let mut found = h.app_slices();
        found.sort();
        assert_eq!(
            found,
            vec![
                SLICE.to_string(),
                "user.slice/user-1001.slice/user@1001.service/app.slice".to_string()
            ]
        );
    }

    #[test]
    fn a_process_is_read_from_proc() {
        let dir = temp();
        let h = host(dir.path());
        let pid = h.paths.proc_root.join("123");
        fs::create_dir_all(&pid).unwrap();
        fs::write(pid.join("cgroup"), "0::/x\n").unwrap();
        symlink("/usr/bin/autark-launcher", pid.join("exe")).unwrap();
        assert_eq!(h.proc_cgroup(123).unwrap(), "0::/x\n");
        assert_eq!(h.proc_exe(123).unwrap(), "/usr/bin/autark-launcher");
        assert_eq!(h.proc_uid(123).unwrap(), fs::metadata(&pid).unwrap().uid());
        assert!(h.proc_cgroup(124).is_err());
        assert!(h.proc_exe(124).is_err());
        assert!(h.proc_uid(124).is_err());
    }

    #[test]
    fn policy_files_come_in_name_order_and_only_regular_small_files() {
        let dir = temp();
        let h = host(dir.path());
        let d = &h.paths.policy_dir;
        fs::create_dir_all(d).unwrap();
        fs::write(d.join("20-b.toml"), "b").unwrap();
        fs::write(d.join("10-a.toml"), "a").unwrap();
        fs::create_dir_all(d.join("30-dir.toml")).unwrap();
        fs::write(
            d.join("40-big.toml"),
            vec![b' '; (MAX_POLICY_FILE + 1) as usize],
        )
        .unwrap();
        fs::write(d.join("50-bin.toml"), [0xff, 0xfe]).unwrap();
        let names: Vec<String> = h.policy_files().into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, vec!["10-a.toml", "20-b.toml"]);
    }

    #[test]
    fn no_policy_folder_is_no_policies() {
        let dir = temp();
        let h = host(dir.path());
        assert!(h.policy_files().is_empty());
    }

    #[test]
    fn answers_are_written_whole_and_replace_the_old_file() {
        let dir = temp();
        let mut h = host(dir.path());
        h.save_answers("[apps]\nfirefox = \"allow\"\n").unwrap();
        h.save_answers("[apps]\nfirefox = \"block\"\n").unwrap();
        let path = h.paths.policy_dir.join(ASKED_FILE);
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "[apps]\nfirefox = \"block\"\n"
        );
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o644
        );
        let left: Vec<_> = fs::read_dir(&h.paths.policy_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left.len(), 1, "no temporary file stays: {left:?}");
        assert_eq!(
            h.policy_files(),
            vec![(
                ASKED_FILE.to_string(),
                "[apps]\nfirefox = \"block\"\n".to_string()
            )]
        );
    }

    #[test]
    fn set_policy_on_a_real_directory_writes_the_asked_file_whole_and_alone() {
        use crate::engine::{Engine, SetError};
        use crate::policy::Policy;
        let dir = temp();
        let _turn = PROGRAMS.lock().unwrap_or_else(|e| e.into_inner());
        fake_nft(dir.path(), "cat > /dev/null");
        let mut engine = Engine::new(host(dir.path()));
        let policy_dir = dir.path().join("etc/net.d");
        fs::create_dir_all(&policy_dir).unwrap();
        fs::write(policy_dir.join("10-owner.toml"), "[apps]\nvlc = \"lan\"\n").unwrap();
        engine.set_policy("firefox", Policy::Block).unwrap();
        engine.set_policy("mpv", Policy::Allow).unwrap();
        let path = policy_dir.join(ASKED_FILE);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("firefox = \"block\"") && text.contains("mpv = \"allow\""));
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o644
        );
        let mut left: Vec<String> = fs::read_dir(&policy_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(
            left,
            [ASKED_FILE, "10-owner.toml"],
            "no temporary file stays"
        );
        // The owner's own file wins over it, so it is refused and nothing changes.
        let before = fs::read_to_string(&path).unwrap();
        assert!(matches!(
            engine.set_policy("vlc", Policy::Block),
            Err(SetError::Overridden(_))
        ));
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
    }

    #[test]
    fn the_state_is_kept_privately_and_read_back() {
        let dir = temp();
        let mut h = host(dir.path());
        assert_eq!(h.load_state(), None);
        h.save_state("[[scope]]\n").unwrap();
        assert_eq!(h.load_state().as_deref(), Some("[[scope]]\n"));
        assert_eq!(
            fs::metadata(&h.paths.state_file)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    /// Writing a program and running it while another thread forks can fail with "text file busy" (the child inherits
    /// the open file); the tests that do so take turns.
    static PROGRAMS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn fake_nft(dir: &Path, body: &str) -> PathBuf {
        let path = dir.join("nft");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn a_script_is_fed_to_nft_on_standard_input() {
        let dir = temp();
        let mut h = host(dir.path());
        let _turn = PROGRAMS.lock().unwrap_or_else(|e| e.into_inner());
        let out = dir.path().join("got");
        fake_nft(
            dir.path(),
            &format!(
                "[ \"$1 $2\" = \"-f -\" ] || exit 7\ncat > {}",
                out.display()
            ),
        );
        h.nft("flush ruleset\n").unwrap();
        assert_eq!(fs::read_to_string(out).unwrap(), "flush ruleset\n");
    }

    #[test]
    fn a_script_nft_refuses_is_an_error_with_its_message() {
        let dir = temp();
        let mut h = host(dir.path());
        let _turn = PROGRAMS.lock().unwrap_or_else(|e| e.into_inner());
        fake_nft(
            dir.path(),
            "cat > /dev/null\necho 'Error: Operation not supported' >&2\nexit 1",
        );
        let err = h.nft("x").unwrap_err();
        assert!(err.contains("Operation not supported"), "{err}");
    }

    #[test]
    fn a_missing_nft_is_an_error() {
        let dir = temp();
        let mut h = host(dir.path());
        assert!(h.nft("x").is_err());
    }
}
