//! The dead man's switch: something that runs `autark-airplane revert <trial>` later.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::process::Command;

/// `Send` and `Sync`, so an [`crate::Airplane`] can be used from a thread of its own: arming runs programs.
pub trait Timer: Send + Sync {
    /// Returns `Ok` only once the revert is certain to run: nothing is blocked otherwise.
    fn arm(&self, trial: &str, seconds: u64) -> io::Result<()>;
    fn disarm(&self, trial: &str);
}

/// Runs `recover` at login (`data/`).
const LOGIN_UNIT: &str = "autark-airplane.service";

/// A transient timer of the user's systemd (`systemd-run --user`), which runs with no session or program of ours left.
pub struct SystemdTimer {
    program: PathBuf,
    systemd_run: PathBuf,
    systemctl: PathBuf,
    loginctl: PathBuf,
}

impl SystemdTimer {
    pub(crate) fn new() -> SystemdTimer {
        SystemdTimer {
            program: program(),
            systemd_run: "systemd-run".into(),
            systemctl: "systemctl".into(),
            loginctl: "loginctl".into(),
        }
    }

    fn arguments(&self, trial: &str, seconds: u64) -> Vec<String> {
        let mut arguments: Vec<String> = [
            "--user",
            "--quiet",
            "--collect",
            &format!("--unit={}", unit(trial)),
            &format!("--on-active={seconds}"),
            "--timer-property=AccuracySec=1s",
            // A revert that fails (a radio that is not back yet) is tried again.
            "--property=Restart=on-failure",
            "--property=RestartSec=10",
            "--",
        ]
        .map(str::to_owned)
        .into();
        arguments.extend([self.program.display().to_string(), "revert".to_owned(), trial.to_owned()]);
        arguments
    }
}

impl SystemdTimer {
    /// The timer does not outlive a reboot, and radio blocks do: what reverts after one has to be set up before anything
    /// is blocked.
    fn survives_a_reboot(&self) -> io::Result<()> {
        let enabled = Command::new(&self.systemctl).args(["--user", "is-enabled", LOGIN_UNIT]).output()?;
        // Not `enabled-runtime`: a reboot forgets that.
        if String::from_utf8_lossy(&enabled.stdout).trim() != "enabled" {
            return Err(io::Error::other(format!(
                "nothing would revert after a reboot. Run: systemctl --user enable {LOGIN_UNIT}"
            )));
        }
        // Without lingering the user's systemd, and the timer with it, ends at logout.
        let user = fs::metadata("/proc/self")?.uid().to_string();
        let linger = Command::new(&self.loginctl).args(["show-user", &user, "--property=Linger"]).output()?;
        if !linger.status.success() || String::from_utf8_lossy(&linger.stdout).trim() != "Linger=yes" {
            return Err(io::Error::other("the revert would end with your session. Run: loginctl enable-linger"));
        }
        Ok(())
    }
}

impl Timer for SystemdTimer {
    fn arm(&self, trial: &str, seconds: u64) -> io::Result<()> {
        self.survives_a_reboot()?;
        let output = Command::new(&self.systemd_run).args(self.arguments(trial, seconds)).output()?;
        if output.status.success() {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&output.stderr);
        Err(io::Error::other(text.lines().next().unwrap_or("systemd-run failed").to_owned()))
    }

    fn disarm(&self, trial: &str) {
        // One that is left running finds its trial gone and does nothing, so a failure here needs no report.
        let _ = Command::new(&self.systemctl)
            .args(["--user", "--quiet", "stop", &format!("{}.timer", unit(trial))])
            .output();
    }
}

fn unit(trial: &str) -> String {
    format!("autark-airplane-revert-{trial}")
}

/// The command line program, also when the caller is another of ours (the bar, Settings): it is installed beside them.
fn program() -> PathBuf {
    let beside = std::env::current_exe().ok().map(|exe| exe.with_file_name("autark-airplane"));
    beside.filter(|path| path.is_file()).unwrap_or_else(|| "autark-airplane".into())
}

/// For a fake laptop (`AUTARK_AIRPLANE_ROOT`): writes down what it was asked, and runs nothing.
pub struct FileTimer(pub PathBuf);

impl FileTimer {
    fn note(&self, line: String) -> io::Result<()> {
        let mut file = OpenOptions::new().create(true).append(true).open(&self.0)?;
        writeln!(file, "{line}")
    }
}

impl Timer for FileTimer {
    fn arm(&self, trial: &str, seconds: u64) -> io::Result<()> {
        self.note(format!("arm {trial} {seconds}"))
    }

    fn disarm(&self, trial: &str) {
        let _ = self.note(format!("disarm {trial}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// systemd-run, systemctl and loginctl as links to a script, on a laptop that is set up for the revert.
    fn faked() -> (tempfile::TempDir, SystemdTimer) {
        let dir = tempfile::tempdir().unwrap();
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake-systemd.sh");
        for name in ["systemd-run", "systemctl", "loginctl"] {
            std::os::unix::fs::symlink(script, dir.path().join(name)).unwrap();
        }
        fs::write(dir.path().join("systemctl.out"), "enabled\n").unwrap();
        fs::write(dir.path().join("loginctl.out"), "Linger=yes\n").unwrap();
        let timer = SystemdTimer {
            program: "/usr/bin/autark-airplane".into(),
            systemd_run: dir.path().join("systemd-run"),
            systemctl: dir.path().join("systemctl"),
            loginctl: dir.path().join("loginctl"),
        };
        (dir, timer)
    }

    fn calls(dir: &tempfile::TempDir) -> String {
        fs::read_to_string(dir.path().join("calls")).unwrap_or_default()
    }

    #[test]
    fn it_is_armed_when_the_revert_can_outlive_a_reboot() {
        let (dir, timer) = faked();
        timer.arm("7-42", 120).unwrap();
        let calls = calls(&dir);
        assert!(calls.contains("systemctl --user is-enabled autark-airplane.service\n"), "{calls}");
        assert!(calls.contains("loginctl show-user ") && calls.contains(" --property=Linger\n"), "{calls}");
        assert!(calls.contains("systemd-run --user --quiet --collect --unit=autark-airplane-revert-7-42 "), "{calls}");
    }

    #[test]
    fn nothing_is_armed_without_what_a_reboot_needs() {
        for (file, content, says) in [
            ("systemctl.out", "disabled\n", "systemctl --user enable autark-airplane.service"),
            // Gone after a reboot, so no use after one.
            ("systemctl.out", "enabled-runtime\n", "systemctl --user enable autark-airplane.service"),
            ("systemctl.out", "not-found\n", "systemctl --user enable autark-airplane.service"),
            ("loginctl.out", "Linger=no\n", "loginctl enable-linger"),
            ("loginctl.exit", "1", "loginctl enable-linger"),
        ] {
            let (dir, timer) = faked();
            fs::write(dir.path().join(file), content).unwrap();
            let error = timer.arm("7-42", 120).unwrap_err().to_string();
            assert!(error.contains(says), "{file} {content:?}: {error}");
            assert!(!calls(&dir).contains("systemd-run "), "{file} {content:?}");
        }
    }

    #[test]
    fn systemd_run_failing_is_not_armed() {
        let (dir, timer) = faked();
        fs::write(dir.path().join("systemd-run.exit"), "1").unwrap();
        fs::write(dir.path().join("systemd-run.err"), "Failed to connect to bus\nmore\n").unwrap();
        assert_eq!(timer.arm("7-42", 120).unwrap_err().to_string(), "Failed to connect to bus");
    }

    #[test]
    fn systemd_is_asked_for_a_one_shot_revert_that_is_retried() {
        let timer = faked().1;
        assert_eq!(
            timer.arguments("7-42", 120).join(" "),
            "--user --quiet --collect --unit=autark-airplane-revert-7-42 --on-active=120 --timer-property=AccuracySec=1s \
             --property=Restart=on-failure --property=RestartSec=10 -- /usr/bin/autark-airplane revert 7-42"
        );
    }
}
